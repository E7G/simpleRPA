import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:file_selector/file_selector.dart';
// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import 'daily_schedule.dart';

typedef ImportJson = Map<String, dynamic>;
typedef ImportCall = Future<String> Function(List<String> arguments);
typedef LegacyPicker = Future<String?> Function();

enum ImportExit { tasks, session, runs }

Future<String?> pickLegacyFile() async {
  final file = await openFile(
    acceptedTypeGroups: const [
      XTypeGroup(
        label: 'simpleRPA (.rpa.json / .scripts.json)',
        extensions: ['rpa.json', 'scripts.json'],
      ),
    ],
  );
  return file?.path;
}

Future<String?> pickLaunchCommands() async {
  final file = await openFile(
    acceptedTypeGroups: const [
      XTypeGroup(label: '旧版启动命令 JSON', extensions: ['json']),
    ],
  );
  return file?.path;
}

/// Readability, material and target checks are delegated to the Rust engine.
/// This route never opens a script for execution and never edits the live
/// config itself. Any save reuses exactly the validated args and revision.
class LegacyImportPage extends StatefulWidget {
  const LegacyImportPage({
    super.key,
    required this.call,
    this.filePicker = pickLegacyFile,
    this.launchPicker = pickLaunchCommands,
    this.showLaunchFile = false,
  });

  final ImportCall call;
  final LegacyPicker filePicker;
  final LegacyPicker launchPicker;
  final bool showLaunchFile;

  @override
  State<LegacyImportPage> createState() => _LegacyImportPageState();
}

class _LegacyImportPageState extends State<LegacyImportPage> {
  final source = TextEditingController();
  final id = TextEditingController();
  final name = TextEditingController();
  final title = TextEditingController();
  final commandFile = TextEditingController();
  final launchExe = TextEditingController();
  final launchArgs = TextEditingController(text: '[]');
  final launchCwd = TextEditingController();
  final queueSpeed = TextEditingController();
  final queueRepeat = TextEditingController();
  final scroll = ScrollController();

  // 0: choose source, 1: inspect/validate/save, 2: saved/next actions.
  int step = 0;
  bool busy = false;
  bool approved = false;
  String launchMode = 'original';
  String? commandId;
  List<ImportJson> oldCommands = const [];
  bool commandFileChecked = false;
  String? commandFileNotice;
  ImportJson? proposal;
  List<String>? validatedArgs;
  List<_QueueEntry>? editedEntries;
  Directory? drafts;
  bool draftChanged = false;
  String? problem;
  String? resultNotice;
  String? statusError;
  ImportJson? state;
  bool queued = false;

  @override
  void dispose() {
    for (final builder in [
      source,
      id,
      name,
      title,
      commandFile,
      launchExe,
      launchArgs,
      launchCwd,
      queueSpeed,
      queueRepeat,
    ]) {
      builder.dispose();
    }
    scroll.dispose();
    final dir = drafts;
    if (dir != null)
      unawaited(
        dir
            .delete(recursive: true)
            .then<void>((_) {})
            .catchError((Object _) {}),
      );
    super.dispose();
  }

  static List<ImportJson> objects(Object? value) =>
      value is List ? value.whereType<ImportJson>().toList() : const [];

  static List<String> strings(Object? value) =>
      value is List ? value.whereType<String>().toList() : const [];

  ImportJson get launch => (proposal?['launch'] as ImportJson?) ?? const {};
  ImportJson? get savedJob {
    final key = proposal?['job_id'];
    for (final job in objects(state?['jobs'])) {
      if (job['id'] == key) return job;
    }
    return null;
  }

  ImportJson get child => (state?['child_session'] as ImportJson?) ?? const {};
  bool get sessionReady => child['agent_ready'] == true;
  bool get paused => (state?['maintenance'] as ImportJson?)?['paused'] == true;
  bool get correctLocation => savedJob?['location'] == 'child_session';

  bool get canSave =>
      !busy &&
      proposal?['ready'] == true &&
      proposal?['location'] == 'child_session' &&
      proposal?['revision'] is String &&
      (proposal!['revision'] as String).isNotEmpty &&
      validatedArgs != null;

  void revise({bool launchChanged = false, bool queueChanged = false}) {
    setState(() {
      validatedArgs = null;
      problem = null;
      if (launchChanged) approved = false;
      if (queueChanged) draftChanged = true;
    });
  }

  void setStep(int value) {
    if (scroll.hasClients) scroll.jumpTo(0);
    setState(() => step = value);
  }

  Future<void> browse() async {
    setState(() {
      busy = true;
      problem = null;
    });
    try {
      final file = await widget.filePicker();
      if (!mounted || file == null) return;
      source.text = file;
      sourceChanged();
    } catch (e) {
      if (mounted) setState(() => problem = '无法打开文件选择器，可粘贴路径。$e');
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  void sourceChanged() {
    setState(() => commandId = null);
    revise(launchChanged: true);
  }

  void launchFileChanged() {
    setState(() {
      commandId = null;
      oldCommands = const [];
      commandFileChecked = false;
      commandFileNotice = null;
    });
    revise(launchChanged: true);
  }

  Future<void> loadLaunchFile({bool browse = false}) async {
    if (busy) return;
    setState(() {
      busy = true;
      commandFileNotice = null;
    });
    try {
      if (browse) {
        final path = await widget.launchPicker();
        if (!mounted || path == null) return;
        commandFile.text = path;
      }
      launchFileChanged();
      final path = commandFile.text.trim();
      if (!absolute(path) || !path.toLowerCase().endsWith('.json')) {
        throw const FormatException('请选择旧版 launch_commands.json 或粘贴完整路径。');
      }
      final value = await callJson(['legacy-commands', path]);
      if (!mounted) return;
      final commands = <String, ImportJson>{
        for (final row in objects(value['commands']))
          if (row['id'] is String && (row['id'] as String).isNotEmpty)
            row['id'] as String: row,
      }.values.toList();
      final errors = strings(value['errors']);
      setState(() {
        oldCommands = commands;
        commandFileChecked = errors.isEmpty;
        commandFileNotice = errors.isNotEmpty
            ? errors.join('\n')
            : '已读取 ${commands.length} 条可查看的启动配置，未执行命令。';
      });
    } on FormatException catch (e) {
      if (mounted) setState(() => commandFileNotice = e.message.toString());
    } catch (e) {
      if (mounted) setState(() => commandFileNotice = '无法读取旧启动命令文件：$e');
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  static bool absolute(String path) =>
      path.startsWith('/') ||
      path.startsWith(r'\\') ||
      RegExp(r'^[a-zA-Z]:[\\/]').hasMatch(path);

  static bool windowsLocal(String path) =>
      RegExp(r'^[a-zA-Z]:[\\/]').hasMatch(path) &&
      !RegExp(r'[<>:"|?*\x00-\x1f]').hasMatch(path.substring(2));

  bool validSource() {
    final path = source.text.trim();
    final lower = path.toLowerCase();
    if (!absolute(path) ||
        !(lower.endsWith('.rpa.json') || lower.endsWith('.scripts.json'))) {
      setState(() => problem = '请选择 .rpa.json 或 .scripts.json 文件，或粘贴完整文件路径。');
      return false;
    }
    return true;
  }

  Future<List<String>> importArguments() async {
    final taskId = id.text.trim();
    final taskName = name.text.trim();
    final window = title.text.trim();
    if (taskId.isNotEmpty &&
        !RegExp(r'^[a-zA-Z0-9_][a-zA-Z0-9_-]*$').hasMatch(taskId)) {
      throw const FormatException('任务 ID 仅允许字母、数字、下划线和短横线，且不能以短横线开头。');
    }
    if (commandFile.text.trim().isNotEmpty && !commandFileChecked) {
      throw const FormatException('旧启动命令文件尚未通过读取检查。请返回选择文件，检查或清空启动命令路径。');
    }
    final args = [
      'import-legacy',
      source.text.trim(),
      '--location',
      'child-session',
      if (taskId.isNotEmpty) '--id=$taskId',
      if (taskName.isNotEmpty) '--name=$taskName',
      if (window.isNotEmpty) '--title=$window',
      if (commandFileChecked)
        '--legacy-command-file=${commandFile.text.trim()}',
      if (commandFileChecked && commandId != null)
        '--legacy-command-id=$commandId',
    ];
    if (launchMode == 'skip') {
      args.add('--skip-launch');
    } else if (launchMode == 'helper') {
      final exe = launchExe.text.trim();
      final cwd = launchCwd.text.trim();
      if (!windowsLocal(exe) || !exe.toLowerCase().endsWith('.exe')) {
        throw const FormatException('请输入可信启动器的本地绝对 .exe 路径。');
      }
      if (cwd.isNotEmpty && !windowsLocal(cwd)) {
        throw const FormatException('启动器工作目录必须是本地绝对路径。');
      }
      dynamic arguments;
      try {
        arguments = jsonDecode(launchArgs.text);
      } on FormatException {
        throw const FormatException(
          '启动参数必须是 JSON 字符串数组，例如 ["--profile","日常任务"]。',
        );
      }
      if (arguments is! List ||
          arguments.any((v) => v is! String || v.contains('\u0000'))) {
        throw const FormatException('每个启动参数都必须是不含空字符的独立字符串。');
      }
      if (!approved) {
        throw const FormatException('检查启动器、参数和工作目录后，勾选明确授权；或选择不导入启动命令。');
      }
      args.addAll([
        '--launch-exe=$exe',
        for (final value in arguments) '--launch-arg=$value',
        if (cwd.isNotEmpty) '--launch-cwd=$cwd',
        '--approve-launch',
      ]);
    }
    if (draftChanged && editedEntries != null) {
      final speed = double.tryParse(queueSpeed.text.trim());
      final repeat = int.tryParse(queueRepeat.text.trim());
      if (speed == null ||
          !speed.isFinite ||
          speed <= 0 ||
          repeat == null ||
          repeat < 1) {
        throw const FormatException('队列速度须为正数，重复次数须为正整数。');
      }
      final dir = drafts ??= await Directory.systemTemp.createTemp(
        'simpleRPA-import-',
      );
      final file = File.fromUri(dir.uri.resolve('queue-draft.json'));
      await file.writeAsString(
        jsonEncode({
          'speed': speed,
          'repeat': repeat,
          'entries': [for (final entry in editedEntries!) entry.encode()],
        }),
        flush: true,
      );
      args.addAll(['--draft', file.path]);
    }
    return args;
  }

  Future<ImportJson> callJson(List<String> args) async {
    final value = jsonDecode(await widget.call(args));
    if (value is! ImportJson) throw const FormatException('执行器没有返回可读取的状态数据。');
    return value;
  }

  Future<void> verify() async {
    if (busy || !validSource()) return;
    if (commandFile.text.trim().isNotEmpty && !commandFileChecked) {
      setState(() => problem = '先读取旧启动命令文件，或清空路径。');
      return;
    }
    if (step == 0) {
      setStep(1);
    } else if (scroll.hasClients) {
      scroll.jumpTo(0);
    }
    setState(() {
      busy = true;
      problem = null;
      validatedArgs = null;
    });
    try {
      final args = await importArguments();
      final value = await callJson(args);
      if (!mounted) return;
      if (value['applied'] == true)
        throw const FormatException('只读检查收到异常的保存状态。请刷新任务列表。');
      setState(() {
        proposal = value;
        if (!draftChanged) {
          editedEntries = value['source_kind'] == 'queue'
              ? objects(value['entries']).map(_QueueEntry.load).toList()
              : null;
          queueSpeed.text = '${value['speed'] ?? 1}';
          queueRepeat.text = '${value['repeat'] ?? 1}';
        }
        if (value['ready'] == true) validatedArgs = List.unmodifiable(args);
      });
    } on FormatException catch (e) {
      if (mounted) setState(() => problem = e.message.toString());
    } catch (e) {
      if (mounted) setState(() => problem = '无法检查旧文件。请核对文件路径和执行器版本。\n$e');
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> save() async {
    if (!canSave) return;
    final args = [
      ...validatedArgs!,
      '--apply',
      '--expected-revision',
      proposal!['revision'] as String,
    ];
    setState(() {
      busy = true;
      problem = null;
    });
    try {
      final value = await callJson(args);
      if (!mounted) return;
      setState(() {
        proposal = value;
        validatedArgs = null;
      });
      if (value['applied'] != true) {
        setState(() => problem = '任务未保存。请根据执行器提示处理，然后重新检查。');
        return;
      }
      if (value['job_id'] is! String || value['location'] != 'child_session') {
        setState(() => problem = '无法核对保存结果。请退出导入并刷新任务，确认任务及执行位置，勿盲目重试。');
        return;
      }
      setStep(2);
      await readStatus();
    } catch (e) {
      if (mounted)
        setState(() {
          validatedArgs = null;
          problem = '未能确认是否保存成功。请先关闭向导并刷新任务列表，勿盲目重试。\n$e';
        });
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<bool> readStatus() async {
    try {
      final value = await callJson(['status']);
      if (!mounted) return false;
      setState(() {
        state = value;
        statusError = null;
      });
      return true;
    } catch (e) {
      if (mounted)
        setState(() {
          state = null;
          statusError = '无法读取执行器状态：$e';
        });
      return false;
    }
  }

  Future<void> refreshStatus() async {
    if (busy) return;
    setState(() => busy = true);
    try {
      await readStatus();
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> afterSave(List<String> args, {required bool run}) async {
    if (busy) return;
    setState(() {
      busy = true;
      resultNotice = null;
      problem = null;
    });
    try {
      // Do not route a task to a different execution location if its
      // configuration was changed by another console after import.
      if (!await readStatus() || !mounted) return;
      if (!correctLocation || (run && (!sessionReady || paused))) {
        setState(() => problem = '执行位置、连接或维护状态已变更。未发送命令；请检查子会话后重试。');
        return;
      }
      final job = proposal!['job_id'] as String;
      await widget.call([
        if (run) 'enqueue' else 'schedule',
        job,
        if (run) ...['--require-location', 'child-session'],
        ...args,
      ]);
      if (!mounted) return;
      setState(() {
        if (run) queued = true;
        resultNotice = run
            ? '已加入 Windows 子会话队列。请到运行记录核对实际结果。'
            : (args.contains('--off')
                  ? '每日计划已关闭。'
                  : '每日计划已保存。子会话可用时，执行器会按计划运行。');
      });
      await readStatus();
    } catch (e) {
      if (mounted) setState(() => problem = '未能确认操作结果；请先刷新任务或运行记录。\n$e');
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> setSchedule() async {
    final selection = await showDailySchedule(
      context,
      current: savedJob?['schedule'] as ImportJson?,
      canDisable: savedJob?['schedule'] != null,
    );
    if (selection != null && mounted) await afterSave(selection, run: false);
  }

  void changeSource() {
    if (busy) return;
    id.clear();
    name.clear();
    title.clear();
    launchExe.clear();
    launchArgs.text = '[]';
    launchCwd.clear();
    setState(() {
      proposal = null;
      validatedArgs = null;
      problem = null;
      editedEntries = null;
      draftChanged = false;
      launchMode = 'original';
      commandId = null;
      approved = false;
    });
    setStep(0);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final c = theme.colorScheme;
    final compact = MediaQuery.sizeOf(context).width < 650;
    return PopScope(
      canPop: !busy,
      child: Scaffold(
        appBar: AppBar(
          automaticallyImplyLeading: false,
          leading: IconButton(
            tooltip: step == 2 ? '回到任务' : '取消导入',
            onPressed: busy
                ? null
                : () => Navigator.pop(context, ImportExit.tasks),
            icon: const Icon(Icons.close_rounded),
          ),
          title: const Text('导入旧脚本 / 队列'),
        ),
        body: SafeArea(
          child: Column(
            children: [
              if (busy) const LinearProgressIndicator(minHeight: 3),
              Expanded(
                child: Align(
                  alignment: Alignment.topCenter,
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: 870),
                    child: ListView(
                      controller: scroll,
                      padding: EdgeInsets.fromLTRB(
                        compact ? 16 : 28,
                        16,
                        compact ? 16 : 28,
                        12,
                      ),
                      children: [
                        Wrap(
                          spacing: 8,
                          runSpacing: 6,
                          children: [
                            for (final (index, label) in [
                              (0, '选择文件'),
                              (1, '检查并保存'),
                              (2, '运行或定时'),
                            ])
                              Chip(
                                avatar: Icon(
                                  index < step
                                      ? Icons.check_circle_outline
                                      : Icons.circle_outlined,
                                  size: 16,
                                ),
                                backgroundColor: step == index
                                    ? c.primaryContainer
                                    : c.surfaceContainerLow,
                                label: Text('${index + 1}  $label'),
                              ),
                          ],
                        ),
                        const SizedBox(height: 16),
                        if (problem != null) ...[
                          message(Icons.error_outline, problem!, error: true),
                          const SizedBox(height: 12),
                        ],
                        if (step == 0) ...choosePage(),
                        if (step == 1) ...reviewPage(),
                        if (step == 2) ...savedPage(),
                      ],
                    ),
                  ),
                ),
              ),
              const Divider(height: 1),
              Padding(
                padding: const EdgeInsets.symmetric(
                  vertical: 12,
                  horizontal: 16,
                ),
                child: Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  alignment: WrapAlignment.center,
                  children: [
                    if (step == 0) ...[
                      TextButton(
                        onPressed: busy
                            ? null
                            : () => Navigator.pop(context, ImportExit.tasks),
                        child: const Text('取消'),
                      ),
                      FilledButton.icon(
                        key: const ValueKey('legacy-continue'),
                        onPressed: busy ? null : verify,
                        icon: const Icon(Icons.arrow_forward_rounded),
                        label: const Text('读取并检查'),
                      ),
                    ],
                    if (step == 1) ...[
                      TextButton(
                        onPressed: busy ? null : changeSource,
                        child: const Text('更换文件'),
                      ),
                      OutlinedButton(
                        key: const ValueKey('legacy-check'),
                        onPressed: busy ? null : verify,
                        child: const Text('重新检查'),
                      ),
                      FilledButton.icon(
                        key: const ValueKey('legacy-save'),
                        onPressed: canSave ? save : null,
                        icon: const Icon(Icons.save_outlined),
                        label: const Text('保存任务'),
                      ),
                    ],
                    if (step == 2) ...[
                      TextButton(
                        onPressed: busy
                            ? null
                            : () => Navigator.pop(context, ImportExit.tasks),
                        child: const Text('回到任务'),
                      ),
                      FilledButton.tonalIcon(
                        onPressed: busy
                            ? null
                            : () => Navigator.pop(context, ImportExit.runs),
                        icon: const Icon(Icons.receipt_long_outlined),
                        label: const Text('查看运行记录'),
                      ),
                    ],
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget message(IconData icon, String content, {bool error = false}) {
    final c = Theme.of(context).colorScheme;
    return Card(
      color: error ? c.errorContainer : c.surfaceContainer,
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Icon(icon, color: error ? c.onErrorContainer : c.primary, size: 23),
            const SizedBox(width: 10),
            Expanded(
              child: SelectableText(
                content,
                style: TextStyle(
                  color: error ? c.onErrorContainer : c.onSurface,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget field(
    String key,
    String label,
    TextEditingController controller, {
    String? hint,
    VoidCallback? onEdited,
    TextInputType? keyboard,
  }) => Padding(
    padding: const EdgeInsets.only(top: 10),
    child: TextField(
      key: ValueKey(key),
      enabled: !busy,
      autocorrect: false,
      controller: controller,
      keyboardType: keyboard,
      onChanged: (_) => (onEdited ?? revise)(),
      decoration: InputDecoration(labelText: label, hintText: hint),
    ),
  );

  List<Widget> choosePage() => [
    Text('选择旧版导出文件', style: Theme.of(context).textTheme.headlineSmall),
    const SizedBox(height: 8),
    const Text(
      '支持单脚本 .rpa.json 和队列 .scripts.json。请保留原文件和同目录的素材，尤其是 .images 文件夹。',
    ),
    field(
      'legacy-source',
      '脚本或队列路径',
      source,
      hint: r'C:\simpleRPA\日常任务.scripts.json',
      onEdited: sourceChanged,
    ),
    const SizedBox(height: 10),
    Align(
      alignment: Alignment.centerLeft,
      child: OutlinedButton.icon(
        key: const ValueKey('legacy-browse'),
        onPressed: busy ? null : browse,
        icon: const Icon(Icons.folder_open_outlined),
        label: const Text('浏览文件'),
      ),
    ),
    const SizedBox(height: 12),
    launchFilePanel(),
    const SizedBox(height: 14),
    message(
      Icons.verified_user_outlined,
      '读取和检查不会启动软件、发送输入或修改原文件。新任务固定使用 Windows 子会话，定时默认关闭。',
    ),
  ];

  Widget launchFilePanel() {
    final selected = oldCommands
        .where((row) => row['id'] == commandId)
        .firstOrNull;
    return Card(
      child: ExpansionTile(
        initiallyExpanded: widget.showLaunchFile || commandFile.text.isNotEmpty,
        title: const Text('旧版启动命令（可选）'),
        subtitle: const Text('如旧队列只保存过命令 ID，可手动选旧版 launch_commands.json。'),
        leading: const Icon(Icons.terminal_outlined),
        childrenPadding: const EdgeInsets.fromLTRB(14, 0, 14, 12),
        children: [
          field(
            'legacy-command-path',
            '旧版启动命令 JSON 路径',
            commandFile,
            onEdited: launchFileChanged,
          ),
          const SizedBox(height: 8),
          Align(
            alignment: Alignment.centerLeft,
            child: Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                OutlinedButton.icon(
                  key: const ValueKey('legacy-command-browse'),
                  onPressed: busy ? null : () => loadLaunchFile(browse: true),
                  icon: const Icon(Icons.folder_open_outlined),
                  label: const Text('选择启动命令文件'),
                ),
                TextButton(
                  key: const ValueKey('legacy-command-read'),
                  onPressed: busy ? null : loadLaunchFile,
                  child: const Text('读取命令列表'),
                ),
              ],
            ),
          ),
          if (commandFileNotice != null)
            Align(
              alignment: Alignment.centerLeft,
              child: SelectableText(commandFileNotice!),
            ),
          if (oldCommands.isNotEmpty) ...[
            DropdownButton<String?>(
              key: const ValueKey('legacy-command-id'),
              isExpanded: true,
              value: commandId,
              hint: const Text('按旧队列记录自动匹配命令 ID'),
              items: [
                const DropdownMenuItem<String?>(
                  value: null,
                  child: Text('按旧队列命令 ID 匹配（默认）'),
                ),
                for (final row in oldCommands)
                  DropdownMenuItem<String?>(
                    value: row['id'] as String,
                    child: Text(
                      "${row['name'] ?? row['id']} · ${row['suggested_exe'] is String ? '有转换建议' : '需重新配置'}",
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
              ],
              onChanged: busy
                  ? null
                  : (value) {
                      setState(() => commandId = value);
                      revise(launchChanged: true);
                    },
            ),
            if (selected != null && selected['suggested_exe'] is String)
              Align(
                alignment: Alignment.centerLeft,
                child: SelectableText(
                  "转换候选：${selected['suggested_exe']}\n参数：${jsonEncode(strings(selected['suggested_args']))}",
                ),
              ),
            if (selected != null && selected['reason'] is String)
              Align(
                alignment: Alignment.centerLeft,
                child: SelectableText(selected['reason'] as String),
              ),
            const Align(
              alignment: Alignment.centerLeft,
              child: Text('单脚本须明确选择一条；下一步仍需要核对或跳过这条启动命令。'),
            ),
          ],
        ],
      ),
    );
  }

  List<Widget> reviewPage() {
    final p = proposal;
    final launchState = launch['state'] as String? ?? 'none';
    final errors = strings(p?['errors']);
    final warnings = strings(p?['warnings']);
    final heading = Theme.of(context).textTheme.titleLarge;
    return [
      Text('素材与目标检查', style: heading),
      const SizedBox(height: 6),
      SelectableText(source.text.trim()),
      field('legacy-id', '任务 ID（留空使用建议）', id, hint: p?['job_id']?.toString()),
      field('legacy-name', '任务名称（留空使用建议）', name, hint: p?['name']?.toString()),
      field(
        'legacy-target',
        '目标窗口的完整标题',
        title,
        hint: p?['target_title']?.toString() ?? '在 Windows 子会话的目标程序中查找',
      ),
      const SizedBox(height: 8),
      const Text('窗口按完整标题匹配，重复标题或退出的窗口无法运行。导入检查不验证在线窗口；实际执行只在子会话定位。'),
      const SizedBox(height: 12),
      message(
        canSave ? Icons.check_circle_outline : Icons.info_outline,
        canSave
            ? '检查通过。保存会添加任务，不会运行脚本或启用计划。'
            : (p == null
                  ? '正在读取；请根据执行器返回的诊断修正问题。'
                  : '修改路径、目标或启动选项后，请重新检查，再保存任务。'),
      ),
      if (errors.isNotEmpty) ...[
        const SizedBox(height: 8),
        message(
          Icons.report_problem_outlined,
          '需要处理的项目（${errors.length}）\n${errors.map((v) => '• $v').join('\n')}',
          error: true,
        ),
      ],
      if (warnings.isNotEmpty) ...[
        const SizedBox(height: 8),
        message(Icons.info_outline, warnings.map((v) => '• $v').join('\n')),
      ],
      if (launchState != 'none' || launchMode != 'original') ...[
        const SizedBox(height: 16),
        startupCard(launchState),
      ],
      if (editedEntries case final entries?) ...[
        const SizedBox(height: 16),
        Text('队列顺序与设置', style: heading),
        const SizedBox(height: 6),
        const Text('可调整顺序、启用项、次数与等待；更改仅保存到新任务草稿，不改写旧队列。'),
        field(
          'legacy-speed',
          '队列播放速度',
          queueSpeed,
          onEdited: () => revise(queueChanged: true),
          keyboard: const TextInputType.numberWithOptions(decimal: true),
        ),
        field(
          'legacy-repeat',
          '队列重复次数',
          queueRepeat,
          onEdited: () => revise(queueChanged: true),
          keyboard: TextInputType.number,
        ),
        const SizedBox(height: 8),
        for (var i = 0; i < entries.length; i++) queueRow(entries, i),
      ],
    ];
  }

  Widget startupCard(String launchState) {
    final marker = switch (launchState) {
      'approved' => '配置已验证，保存后可在子会话运行',
      'skipped' => '已选择不保留旧启动命令',
      'unsupported' => '旧启动格式无法直接转换',
      'stale' => '旧启动记录需要重新核对',
      _ => '旧启动命令需单独确认',
    };
    final suggested = launch['suggested_exe'];
    final suggestion = strings(launch['suggested_args']);
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text('旧版启动命令', style: Theme.of(context).textTheme.titleMedium),
            Text(marker),
            if (commandId != null) Text('选择的旧命令 ID：$commandId'),
            if (launch['delay_after_launch'] case final num seconds
                when seconds > 0)
              Text('启动后等待 $seconds 秒。'),

            if (launch['reason'] case final String reason
                when reason.isNotEmpty)
              SelectableText(reason),
            const SizedBox(height: 8),
            const Text('不会执行或复制旧版命令行。可以手动在子会话打开目标程序，或明确指定你信任的本地启动器。'),
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                for (final (value, label) in [
                  ('original', '待确认'),
                  ('skip', '不导入启动命令'),
                  ('helper', '配置本地启动器'),
                ])
                  ChoiceChip(
                    key: ValueKey('legacy-launch-$value'),
                    label: Text(label),
                    selected: launchMode == value,
                    onSelected: busy
                        ? null
                        : (_) {
                            setState(() => launchMode = value);
                            revise(launchChanged: true);
                          },
                  ),
              ],
            ),
            if (launchMode == 'helper') ...[
              if (suggested is String && suggested.isNotEmpty) ...[
                SelectableText(
                  '执行器的转换建议（不自动采用）：\n$suggested\n${jsonEncode(suggestion)}',
                ),
                Align(
                  alignment: Alignment.centerLeft,
                  child: TextButton(
                    onPressed: busy
                        ? null
                        : () {
                            launchExe.text = suggested;
                            launchArgs.text = jsonEncode(suggestion);
                            revise(launchChanged: true);
                          },
                    child: const Text('填入建议后检查'),
                  ),
                ),
              ],
              field(
                'legacy-launch-exe',
                '启动器 .exe 完整路径',
                launchExe,
                onEdited: () => revise(launchChanged: true),
              ),
              field(
                'legacy-launch-args',
                '启动参数（JSON 字符串数组）',
                launchArgs,
                hint: '["--profile","日常任务"]',
                onEdited: () => revise(launchChanged: true),
              ),
              field(
                'legacy-launch-cwd',
                '工作目录（可选）',
                launchCwd,
                onEdited: () => revise(launchChanged: true),
              ),
              CheckboxListTile(
                key: const ValueKey('legacy-launch-approval'),
                value: approved,
                onChanged: busy
                    ? null
                    : (value) {
                        setState(() => approved = value == true);
                        revise();
                      },
                contentPadding: EdgeInsets.zero,
                title: const Text('我已检查这个程序、参数和目录，并允许它作为此任务的子会话启动器'),
                subtitle: const Text('检查及保存时不会启动它。'),
              ),
            ],
          ],
        ),
      ),
    );
  }

  Widget queueRow(List<_QueueEntry> entries, int i) {
    final row = entries[i];
    return Card(
      margin: const EdgeInsets.only(bottom: 5),
      child: ListTile(
        leading: Checkbox(
          semanticLabel: '启用 ${row.name}',
          value: row.enabled,
          onChanged: busy
              ? null
              : (v) {
                  row.enabled = v == true;
                  revise(queueChanged: true);
                },
        ),
        title: Text('${i + 1}. ${row.name}'),
        subtitle: Text(
          '${row.path}\n重复 ${row.repeat} 次 · 等待 ${row.delay} 秒',
          maxLines: 3,
          overflow: TextOverflow.ellipsis,
        ),
        trailing: PopupMenuButton<String>(
          enabled: !busy,
          tooltip: '调整此项',
          onSelected: (action) async {
            if (action == 'edit') {
              final change = await showDialog<_QueueEntry>(
                context: context,
                builder: (_) => _EntryDialog(entry: row),
              );
              if (change != null && mounted) {
                entries[i] = change;
                revise(queueChanged: true);
              }
            } else {
              final next = action == 'up' ? i - 1 : i + 1;
              entries.removeAt(i);
              entries.insert(next, row);
              revise(queueChanged: true);
            }
          },
          itemBuilder: (_) => [
            PopupMenuItem(enabled: i > 0, value: 'up', child: const Text('上移')),
            PopupMenuItem(
              enabled: i < entries.length - 1,
              value: 'down',
              child: const Text('下移'),
            ),
            const PopupMenuItem(value: 'edit', child: Text('修改路径 / 重复 / 等待')),
          ],
        ),
      ),
    );
  }

  List<Widget> savedPage() {
    final task = savedJob;
    return [
      Text('已保存任务', style: Theme.of(context).textTheme.headlineSmall),
      const SizedBox(height: 8),
      Text('${proposal?['name'] ?? proposal?['job_id']} · Windows 子会话'),
      Text(scheduleSummary(task?['schedule'] as ImportJson?)),
      const SizedBox(height: 12),
      if (statusError != null)
        message(Icons.info_outline, statusError!, error: true),
      if (!correctLocation && state != null)
        message(Icons.link_off_rounded, '当前状态未找到此子会话任务。请刷新，或返回任务列表核对位置。'),
      if (!sessionReady) ...[
        const SizedBox(height: 8),
        message(
          Icons.desktop_windows_outlined,
          '尚未连接 Windows 子会话。先到「子会话」页启用功能并连接，将目标程序打开在子会话中，之后再运行。不会退回主桌面。',
        ),
      ],
      if (paused)
        message(Icons.pause_circle_outline, '维护模式暂停领取任务。确认更新完毕后，在任务页恢复领取。'),
      const SizedBox(height: 12),
      Wrap(
        spacing: 10,
        runSpacing: 8,
        children: [
          FilledButton.icon(
            key: const ValueKey('legacy-run'),
            onPressed:
                !busy && !queued && correctLocation && sessionReady && !paused
                ? () => afterSave(const [], run: true)
                : null,
            icon: const Icon(Icons.play_arrow_rounded),
            label: Text(queued ? '已加入队列' : '在子会话立即排队'),
          ),
          OutlinedButton.icon(
            key: const ValueKey('legacy-schedule'),
            onPressed: !busy && correctLocation ? setSchedule : null,
            icon: const Icon(Icons.schedule_rounded),
            label: const Text('设置每日计划'),
          ),
          OutlinedButton(
            onPressed: busy
                ? null
                : () => Navigator.pop(context, ImportExit.session),
            child: const Text('前往子会话'),
          ),
          TextButton.icon(
            onPressed: busy ? null : refreshStatus,
            icon: const Icon(Icons.refresh),
            label: const Text('刷新执行器状态'),
          ),
        ],
      ),
      if (resultNotice != null) ...[
        const SizedBox(height: 12),
        message(Icons.check_circle_outline, resultNotice!),
      ],
    ];
  }
}

class _QueueEntry {
  _QueueEntry(
    this.index,
    this.name,
    this.path,
    this.enabled,
    this.repeat,
    this.delay, {
    this.pathOverride,
  });

  factory _QueueEntry.load(ImportJson data) => _QueueEntry(
    data['index'] as int,
    (data['name'] ?? data['path'] ?? '脚本').toString(),
    data['resolved_path']?.toString() ?? data['path']?.toString() ?? '',
    data['enabled'] == true,
    data['repeat'] as int? ?? 1,
    data['delay_before'] as num? ?? 0,
  );

  final int index;
  final String name;
  final String path;
  bool enabled;
  final int repeat;
  final num delay;
  final String? pathOverride;
  ImportJson encode() => {
    'index': index,
    'enabled': enabled,
    'repeat': repeat,
    'delay_before': delay,
    if (pathOverride != null) 'path': pathOverride,
  };
}

class _EntryDialog extends StatefulWidget {
  const _EntryDialog({required this.entry});
  final _QueueEntry entry;

  @override
  State<_EntryDialog> createState() => _EntryDialogState();
}

class _EntryDialogState extends State<_EntryDialog> {
  final form = GlobalKey<FormState>();
  late final TextEditingController path, repeat, delay;
  @override
  void initState() {
    super.initState();
    path = TextEditingController(text: widget.entry.path);
    repeat = TextEditingController(text: '${widget.entry.repeat}');
    delay = TextEditingController(text: '${widget.entry.delay}');
  }

  @override
  void dispose() {
    path.dispose();
    repeat.dispose();
    delay.dispose();
    super.dispose();
  }

  Widget input(
    String label,
    TextEditingController controller,
    String? Function(String?) check,
  ) => Padding(
    padding: const EdgeInsets.only(bottom: 10),
    child: TextFormField(
      controller: controller,
      validator: check,
      decoration: InputDecoration(labelText: label),
    ),
  );

  @override
  Widget build(BuildContext context) => AlertDialog(
    title: Text(widget.entry.name),
    content: SizedBox(
      width: 460,
      child: SingleChildScrollView(
        child: Form(
          key: form,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              input(
                '脚本路径',
                path,
                (v) => v?.trim().toLowerCase().endsWith('.rpa.json') == true
                    ? null
                    : '请输入 .rpa.json 脚本路径',
              ),
              input(
                '重复次数',
                repeat,
                (v) =>
                    (int.tryParse(v?.trim() ?? '') ?? 0) > 0 ? null : '请输入正整数',
              ),
              input('开始前等待（秒）', delay, (v) {
                final number = double.tryParse(v?.trim() ?? '');
                return number != null && number.isFinite && number >= 0
                    ? null
                    : '请输入非负秒数';
              }),
            ],
          ),
        ),
      ),
    ),
    actions: [
      TextButton(
        onPressed: () => Navigator.pop(context),
        child: const Text('取消'),
      ),
      FilledButton(
        onPressed: () {
          if (!form.currentState!.validate()) return;
          Navigator.pop(
            context,
            _QueueEntry(
              widget.entry.index,
              widget.entry.name,
              path.text.trim(),
              widget.entry.enabled,
              int.parse(repeat.text.trim()),
              num.parse(delay.text.trim()),
              pathOverride: path.text.trim() == widget.entry.path
                  ? widget.entry.pathOverride
                  : path.text.trim(),
            ),
          );
        },
        child: const Text('保存草稿'),
      ),
    ],
  );
}
