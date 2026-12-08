use anyhow::{bail, Context, Result};
use std::{
    io::{Read, Seek},
    path::Path,
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq)]
pub enum Scope {
    Tree,
    Child,
}

pub fn invoke(
    program: &Path,
    args: &[String],
    directory: Option<&Path>,
    timeout: Duration,
    capture: bool,
    scope: Scope,
) -> Result<(ExitStatus, Vec<u8>)> {
    let mut output = tempfile::tempfile()?;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if let Some(directory) = directory {
        command.current_dir(directory);
    }
    if capture {
        command.stdout(output.try_clone()?);
    } else {
        command.stdout(Stdio::null());
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if scope == Scope::Tree {
            command.process_group(0);
        }
        #[cfg(target_os = "linux")]
        unsafe {
            let parent = libc::getpid();
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::other("parent exited during spawn"));
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    #[cfg(windows)]
    let job = (scope == Scope::Tree)
        .then(windows_job::Job::new)
        .transpose()?;
    let mut child = command
        .spawn()
        .with_context(|| format!("启动 {}", program.display()))?;
    #[cfg(windows)]
    if let Some(job) = &job {
        if let Err(error) = job.assign(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.into());
        }
    }
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !capture {
                return Ok((status, Vec::new()));
            }
            output.rewind()?;
            let mut bytes = Vec::new();
            output.take(32 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > 32 * 1024 * 1024 {
                bail!("子进程输出超过 32 MiB");
            }
            return Ok((status, bytes));
        }
        if started.elapsed() >= timeout {
            #[cfg(unix)]
            if scope == Scope::Tree {
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            bail!("{} 执行超时", program.display());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
mod windows_job {
    use std::{io, mem, os::windows::io::AsRawHandle, process::Child, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::*,
    };

    pub struct Job(HANDLE);

    impl Job {
        pub fn new() -> io::Result<Self> {
            let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(handle);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { mem::zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    mem::size_of_val(&limits) as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        pub fn assign(&self, child: &Child) -> io::Result<()> {
            if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle().cast()) } == 0 {
                let error = io::Error::last_os_error();
                if !child_exited(child) {
                    return Err(error);
                }
            }
            Ok(())
        }
    }

    fn child_exited(child: &Child) -> bool {
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        unsafe { WaitForSingleObject(child.as_raw_handle().cast(), 0) == 0 }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
