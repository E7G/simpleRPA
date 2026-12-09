using SimpleRpa.ChildSession;

static void Check(bool value, string name)
{
    if (!value) throw new Exception(name);
}

var policy = new RetryBudget();
long clock = 10_000;
foreach (var delay in new[] { 2, 5, 12, 25, 45 })
{
    Check(policy.Schedule(clock), "should accept known transient transport failure");
    Check(policy.Remaining(clock) == delay, "expected bounded exponential delay");
    Check(!policy.CanRun(clock + delay * 1000 - 1), "retry must not race the deadline");
    clock += delay * 1000;
    Check(policy.CanRun(clock), "retry at the deadline");
    policy.ClearDue();
}
Check(!policy.Schedule(clock), "sixth retry is forbidden");
policy.Reset();
Check(policy.Attempt == 0 && policy.Schedule(clock) && policy.Remaining(clock) == 2, "explicit retry resets a budget");
Check(Recovery.Classify(516, 0) == DisconnectKind.Transport, "documented transport");
Check(Recovery.Classify(516, 9) == DisconnectKind.Policy, "policy supersedes transport");
Check(Recovery.Classify(1, 10) == DisconnectKind.Credentials, "fresh credentials supersede local status");
Check(Recovery.Classify(2055, 0) == DisconnectKind.Credentials, "bad password is terminal");
Check(Recovery.Classify(3335, 0) == DisconnectKind.Policy, "account lockout is terminal");
Check(Recovery.Classify(516, 12) == DisconnectKind.Stopped, "Windows logout must not reconnect");
Check(Recovery.Classify(1, 0) == DisconnectKind.Stopped, "intentional client stop is terminal");
Check(Recovery.Classify(0, 0) == DisconnectKind.Unknown, "unknown disconnect is not retried");
Check(Recovery.LogonFailure(unchecked((int)0xc000006e)) == DisconnectKind.Policy, "account restriction");
Check(!Recovery.IsLogonFailure(3), "a warning is not a rejected logon");
Console.WriteLine("Child-session recovery policy tests passed.");
