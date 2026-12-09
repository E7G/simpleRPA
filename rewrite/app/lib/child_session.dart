// ignore: deprecated_member_use
import 'package:flutter/material.dart';

typedef SessionJson = Map<String, dynamic>;

enum SessionPhase {
  loading,
  stale,
  unsupported,
  unconfigured,
  disabled,
  idle,
  connecting,
  authRequired,
  reconnecting,
  waitingWorker,
  ready,
  disconnecting,
  failure,
}

enum SessionAction {
  enable('启用 Windows 子会话', ['session', 'enable']),
  connect('连接子会话', ['session', 'connect']),
  login('使用 Windows 凭据登录', ['session', 'connect', '--prompt']),
  show('打开预览', ['session', 'preview']),
  hide('隐藏预览', ['session', 'hide']),
  disconnect('断开连接', ['session', 'disconnect']);

  const SessionAction(this.label, this.arguments);
  final String label;
  final List<String> arguments;

  IconData get icon => switch (this) {
    enable => Icons.admin_panel_settings_outlined,
    connect => Icons.link_rounded,
    login => Icons.login_rounded,
    show => Icons.visibility_outlined,
    hide => Icons.visibility_off_outlined,
    disconnect => Icons.link_off_rounded,
  };
}

/// UI interpretation of an observation, never an authority for session identity.
/// Native and worker guardrails still authorize each command. Legacy engine
/// snapshots have fewer fields; no positive permission is inferred from a stale
/// snapshot or from seeing a Windows session ID without an agent heartbeat.
class ChildSessionStatus {
  ChildSessionStatus({
    required this.raw,
    required this.now,
    this.checkedAt,
    this.readError,
    this.refreshing = false,
    this.maintenancePaused = false,
    this.jobs = const [],
    this.runs = const [],
  });

  final SessionJson raw;
  final DateTime now;
  final DateTime? checkedAt;
  final String? readError;
  final bool refreshing;
  final bool maintenancePaused;
  final List<SessionJson> jobs;
  final List<SessionJson> runs;

  static const maxSnapshotAge = Duration(seconds: 12);
  static const queuedStates = {'queued', 'waiting'};
  static const activeStates = {'checking', 'running'};

  bool get supported => raw['supported'] == true;
  bool get configured => raw['configured'] == true;
  bool get helperReady => raw['helper_ready'] == true;
  bool get enabled => raw['enabled'] == true;
  bool get prerequisites => supported && configured && helperReady && enabled;
  bool get controllerLive => raw['controller_live'] == true;
  bool get agentReady => raw['agent_ready'] == true;
  bool get desired => raw['desired_connected'] == true;
  int? get sessionId => positiveInt(raw['session_id']);
  String? get state => string(raw['state']);
  String? get reason => string(raw['reason_code']);
  String? get detail => string(raw['message']) ?? string(raw['detail']);

  static int? positiveInt(Object? v) => v is int && v > 0 ? v : null;
  static int? count(Object? v) => v is int && v >= 0 ? v : null;
  static String? string(Object? v) =>
      v is String && v.trim().isNotEmpty ? v.trim() : null;

  Duration? get age => checkedAt == null ? null : now.difference(checkedAt!);
  bool get fresh =>
      readError == null &&
      (age?.abs() ?? maxSnapshotAge) < maxSnapshotAge &&
      raw.isNotEmpty;
  DateTime? get heartbeat =>
      epoch(raw['heartbeat_seen_at'] ?? raw['agent_seen_at']);
  DateTime? get controllerHeartbeat => epoch(raw['controller_seen_at']);
  static DateTime? epoch(Object? seconds) {
    // Reject malformed values before converting into a Dart DateTime.
    return seconds is int && seconds >= 0 && seconds <= 8_640_000_000_000
        ? DateTime.fromMillisecondsSinceEpoch(seconds * 1000)
        : null;
  }

  bool? get previewVisible {
    if (!controllerLive) return null;
    final value = raw['preview_visible'] ?? raw['preview'];
    return value is bool ? value : null;
  }

  int get assigned =>
      jobs.where((job) => job['location'] == 'child_session').length;
  Iterable<SessionJson> get childRuns =>
      runs.where((run) => run['location'] == 'child_session');
  int get queued =>
      count(raw['queued_count']) ??
      childRuns.where((run) => queuedStates.contains(run['state'])).length;
  int get active =>
      count(raw['in_flight_count']) ??
      childRuns.where((run) => activeStates.contains(run['state'])).length;
  bool get exactCounts =>
      count(raw['queued_count']) != null &&
      count(raw['in_flight_count']) != null;
  bool get busy => raw['busy'] == true || active > 0;
  int? get retryAttempt => positiveInt(raw['retry_attempt']);
  int? get retrySeconds {
    final val = count(raw['retry_after_seconds']);
    if (!fresh || val == null) return null;
    return (val - (age?.inSeconds ?? 0)).clamp(0, val);
  }

  SessionPhase get phase {
    if (!fresh)
      return readError != null || checkedAt != null
          ? SessionPhase.stale
          : SessionPhase.loading;
    if (!supported || state == 'unsupported') return SessionPhase.unsupported;
    if (!configured || !helperReady) return SessionPhase.unconfigured;
    if (!enabled || state == 'disabled') return SessionPhase.disabled;
    return switch (state) {
      'disconnecting' => SessionPhase.disconnecting,
      'auth_required' => SessionPhase.authRequired,
      'reconnecting' => SessionPhase.reconnecting,
      'connecting' =>
        controllerLive || desired
            ? SessionPhase.connecting
            : SessionPhase.failure,
      'waiting_worker' || 'agent_error' =>
        controllerLive || sessionId != null
            ? SessionPhase.waitingWorker
            : SessionPhase.failure,
      'ready' || 'connected' =>
        agentReady && controllerLive
            ? SessionPhase.ready
            : controllerLive || sessionId != null
            ? SessionPhase.waitingWorker
            : SessionPhase.idle,
      'error' =>
        _legacyCredentialHint
            ? SessionPhase.authRequired
            : SessionPhase.failure,
      'disconnected' when _legacyCredentialHint => SessionPhase.authRequired,
      _ =>
        agentReady && controllerLive
            ? SessionPhase.ready
            : sessionId != null && controllerLive
            ? SessionPhase.waitingWorker
            : SessionPhase.idle,
    };
  }

  bool get _legacyCredentialHint =>
      reason == 'auth_required' ||
      reason == 'credentials_required' ||
      reason == 'credential_cancelled' ||
      detail?.contains('已取消 Windows 凭据提示') == true;

  bool get hasSessionControl =>
      controllerLive &&
      (desired ||
          sessionId != null ||
          const {
            SessionPhase.authRequired,
            SessionPhase.connecting,
            SessionPhase.reconnecting,
            SessionPhase.waitingWorker,
            SessionPhase.ready,
            SessionPhase.disconnecting,
            SessionPhase.failure,
          }.contains(phase));

  bool get canShowHide =>
      fresh &&
      prerequisites &&
      controllerLive &&
      previewVisible != null &&
      phase != SessionPhase.disconnecting &&
      raw['can_preview'] != false;

  bool allows(SessionAction action) {
    if (!fresh || (action != SessionAction.enable && !prerequisites))
      return false;
    return switch (action) {
      SessionAction.enable =>
        phase == SessionPhase.disabled && raw['can_enable'] != false,
      SessionAction.connect =>
        !busy &&
            (phase == SessionPhase.idle || phase == SessionPhase.failure) &&
            raw['can_connect'] != false,
      SessionAction.login =>
        !busy &&
            phase == SessionPhase.authRequired &&
            raw['can_prompt'] != false &&
            raw['credential_prompt_open'] != true,
      SessionAction.show => canShowHide && !previewVisible!,
      SessionAction.hide => canShowHide && previewVisible!,
      SessionAction.disconnect =>
        hasSessionControl &&
            !busy &&
            phase != SessionPhase.disconnecting &&
            raw['can_disconnect'] != false,
    };
  }

  SessionAction? get primary => switch (phase) {
    SessionPhase.disabled => SessionAction.enable,
    SessionPhase.idle || SessionPhase.failure => SessionAction.connect,
    SessionPhase.authRequired => SessionAction.login,
    _ => null,
  };

  String get headline => switch (phase) {
    SessionPhase.loading => '正在读取子会话状态',
    SessionPhase.stale => '子会话状态未确认',
    SessionPhase.unsupported => '当前环境无法使用子会话',
    SessionPhase.unconfigured => '尚未配置子会话控制器',
    SessionPhase.disabled => 'Windows 子会话尚未启用',
    SessionPhase.idle => '子会话未连接',
    SessionPhase.connecting => '正在建立子会话',
    SessionPhase.authRequired => '需要处理 Windows 凭据',
    SessionPhase.reconnecting => '正在等待重连',
    SessionPhase.waitingWorker => '桌面已连接，执行器尚未就绪',
    SessionPhase.ready => '子会话已就绪',
    SessionPhase.disconnecting => '正在断开子会话',
    SessionPhase.failure => '子会话连接失败',
  };

  String get guidance => switch (phase) {
    SessionPhase.loading => '等待从本机执行器获取状态。',
    SessionPhase.stale =>
      raw.isEmpty && readError == null
          ? '当前执行器未返回子会话数据。请使用同一试用包中的控制台和执行器。'
          : '上次数据仅供参考；先刷新，确认连接状态后再操作。',
    SessionPhase.unsupported => '请在支持子会话的 Windows 电脑上，从本机物理桌面打开控制台。不需要开放远程端口。',
    SessionPhase.unconfigured =>
      configured
          ? '未找到控制器程序。请完整解压试用包，并核对 child_session.helper 配置。'
          : '请从完整试用包启动，或在本地配置中设置 child_session.helper。',
    SessionPhase.disabled =>
      raw['can_enable'] == false
          ? '当前环境无法请求启用。请检查控制器提示，并在本机 Windows 桌面重新检查。'
          : '首次使用需启用 Windows 子会话。管理员确认由 Windows 弹出，启用不会立即连接。',
    SessionPhase.idle =>
      raw['can_connect'] == false || busy
          ? '当前状态暂不允许连接。请检查控制器提示和子会话任务，等候下一次刷新。'
          : '点击连接。初次连接如需登录，请在 Windows 界面处理。',
    SessionPhase.connecting => '等待 Windows 建立独立桌面。暂不重复连接；如果预览可用，可查看系统提示。',
    SessionPhase.authRequired =>
      raw['credential_prompt_open'] == true
          ? 'Windows 凭据提示已打开，请在系统窗口处理。simpleRPA 不收集或保存密码。'
          : '通过 Windows 凭据提示登录。simpleRPA 不收集或保存密码。',
    SessionPhase.reconnecting => '连接暂时中断；控制器按退避策略重试。排队任务不会回退到主桌面。',
    SessionPhase.waitingWorker =>
      canShowHide
          ? '请等待子会话执行器上线。可通过预览检查 Windows 是否已进入桌面；未就绪时不会领取任务。'
          : '请等待子会话执行器上线。未就绪时不会领取任务。',
    SessionPhase.ready => '独立桌面与执行器都在线。可以隐藏预览，任务继续在子会话运行。',
    SessionPhase.disconnecting => '等待控制器确认连接已结束；不会启动新的连接。',
    SessionPhase.failure => '请参考下方状态原因。确认本机控制台、Windows 登录和系统权限后重试。',
  };

  IconData get phaseIcon => switch (phase) {
    SessionPhase.ready => Icons.check_circle_outline_rounded,
    SessionPhase.connecting ||
    SessionPhase.reconnecting ||
    SessionPhase.waitingWorker ||
    SessionPhase.disconnecting => Icons.sync_rounded,
    SessionPhase.authRequired => Icons.key_rounded,
    SessionPhase.disabled ||
    SessionPhase.unconfigured => Icons.settings_outlined,
    SessionPhase.stale ||
    SessionPhase.failure ||
    SessionPhase.unsupported => Icons.warning_amber_rounded,
    _ => Icons.desktop_windows_rounded,
  };

  double get progress => switch (phase) {
    SessionPhase.ready => 1,
    SessionPhase.waitingWorker => 2 / 3,
    SessionPhase.authRequired ||
    SessionPhase.connecting ||
    SessionPhase.reconnecting ||
    SessionPhase.idle ||
    SessionPhase.failure => 1 / 3,
    _ => 0,
  };
}

/// Prevent duplicate requests in the interval between transport acknowledgment
/// and a newer native observation. Neither success nor isolation is inferred
/// from a process exit code alone.
class SessionRequest {
  SessionRequest(this.action, this.sentAt, ChildSessionStatus before)
    : previousState = before.state,
      previousReason = before.reason,
      previousDetail = before.detail;

  final SessionAction action;
  final DateTime sentAt;
  final String? previousState, previousReason, previousDetail;

  Duration get wait =>
      action == SessionAction.enable || action == SessionAction.login
      ? const Duration(seconds: 20)
      : const Duration(seconds: 9);

  bool expired(DateTime now) => now.difference(sentAt) >= wait;

  bool confirmedBy(ChildSessionStatus next) {
    if (!next.fresh) return false;
    final changed =
        next.state != previousState ||
        next.reason != previousReason ||
        next.detail != previousDetail;
    return switch (action) {
      SessionAction.enable =>
        next.enabled || (changed && next.state == 'error'),
      SessionAction.connect =>
        const {
              SessionPhase.connecting,
              SessionPhase.reconnecting,
              SessionPhase.authRequired,
              SessionPhase.waitingWorker,
              SessionPhase.ready,
            }.contains(next.phase) ||
            (changed && next.phase == SessionPhase.failure),
      SessionAction.login =>
        const {
              SessionPhase.connecting,
              SessionPhase.waitingWorker,
              SessionPhase.ready,
              SessionPhase.reconnecting,
            }.contains(next.phase) ||
            (changed && next.phase == SessionPhase.failure),
      SessionAction.show => next.previewVisible == true,
      SessionAction.hide => next.previewVisible == false,
      SessionAction.disconnect =>
        next.phase == SessionPhase.disconnecting ||
            (!next.controllerLive && next.phase == SessionPhase.idle),
    };
  }

  String get waitingLabel => switch (action) {
    SessionAction.enable => '已请求启用。请查看 Windows 管理员授权提示。',
    SessionAction.connect => '已请求连接。等待 Windows 确认。',
    SessionAction.login => '已请求 Windows 凭据提示。请在系统窗口完成登录。',
    SessionAction.show || SessionAction.hide => '正在确认预览状态。',
    SessionAction.disconnect => '已请求断开。等待控制器确认。',
  };

  String get unconfirmedLabel =>
      '尚未确认「${action.label}」的结果。请先查看 Windows 提示和当前状态，再决定是否重试。';
}

class ChildSessionPanel extends StatelessWidget {
  const ChildSessionPanel({
    super.key,
    required this.status,
    required this.locked,
    required this.onAction,
    required this.onRefresh,
    required this.onJobs,
    required this.onRuns,
    this.pending,
    this.notice,
  });

  final ChildSessionStatus status;
  final bool locked;
  final SessionRequest? pending;
  final String? notice;
  final void Function(SessionAction) onAction;
  final VoidCallback onRefresh, onJobs, onRuns;

  VoidCallback? action(SessionAction a) =>
      locked || pending != null || !status.allows(a) ? null : () => onAction(a);

  String stamp(DateTime t) {
    final local = t.toLocal();
    String n(int v) => v.toString().padLeft(2, '0');
    return '${n(local.month)}-${n(local.day)} ${n(local.hour)}:${n(local.minute)}:${n(local.second)}';
  }

  Widget info(String title, Widget child) => Card(
    child: Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            title,
            style: const TextStyle(fontWeight: FontWeight.w700, fontSize: 16),
          ),
          const SizedBox(height: 10),
          child,
        ],
      ),
    ),
  );

  Widget values(List<(String, String)> rows) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      for (final (label, value) in rows)
        Padding(
          padding: const EdgeInsets.only(bottom: 6),
          child: Row(
            children: [
              Expanded(flex: 5, child: Text(label)),
              const SizedBox(width: 12),
              Expanded(
                flex: 6,
                child: Text(
                  value,
                  textAlign: TextAlign.end,
                  style: const TextStyle(fontWeight: FontWeight.w600),
                ),
              ),
            ],
          ),
        ),
    ],
  );

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    final c = t.colorScheme;
    final isReady = status.phase == SessionPhase.ready;
    final (surface, titleColor) = switch (status.phase) {
      SessionPhase.ready => (c.tertiaryContainer, c.onTertiaryContainer),
      SessionPhase.failure ||
      SessionPhase.unsupported => (c.errorContainer, c.onErrorContainer),
      SessionPhase.stale ||
      SessionPhase.loading => (c.surfaceContainerHigh, c.onSurface),
      _ => (c.primaryContainer, c.onPrimaryContainer),
    };
    final primary = status.primary;
    final preview = status.previewVisible;
    final previewAction = preview == true
        ? SessionAction.hide
        : SessionAction.show;
    final now = status.checkedAt;
    final timestamp = now == null ? '尚未取得状态' : '最近刷新 ${stamp(now)}';
    final retry = status.retrySeconds;
    final attempt = status.retryAttempt;
    final detail = status.detail;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          'Windows 子会话',
          style: t.textTheme.headlineSmall?.copyWith(
            fontWeight: FontWeight.w700,
          ),
        ),
        const SizedBox(height: 5),
        Text(
          '在独立 Windows 桌面运行分配的任务，不抢占主桌面的鼠标和键盘。',
          style: TextStyle(color: c.onSurfaceVariant),
        ),
        const SizedBox(height: 14),
        Card(
          color: surface,
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Icon(status.phaseIcon, size: 27, color: titleColor),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Text(
                        status.headline,
                        style: t.textTheme.titleLarge?.copyWith(
                          fontWeight: FontWeight.w700,
                          color: titleColor,
                        ),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 9),
                Text(status.guidance, style: TextStyle(color: titleColor)),
                if (detail != null &&
                    status.fresh &&
                    detail != status.guidance) ...[
                  const SizedBox(height: 8),
                  SelectableText(
                    '控制器：$detail',
                    style: TextStyle(color: titleColor),
                  ),
                ],
                if (status.phase == SessionPhase.reconnecting &&
                    (retry != null || attempt != null)) ...[
                  const SizedBox(height: 7),
                  Text(
                    [
                      if (attempt != null) '第 $attempt 次尝试',
                      if (retry != null)
                        (retry == 0 ? '等待控制器启动下一次尝试' : '下次尝试约 $retry 秒后'),
                    ].join(' · '),
                    style: TextStyle(
                      color: titleColor,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ],
                if (pending != null || notice != null) ...[
                  const SizedBox(height: 8),
                  Semantics(
                    liveRegion: true,
                    child: Text(
                      pending?.waitingLabel ?? notice!,
                      style: TextStyle(
                        color: titleColor,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                ],
                if (primary != null || status.canShowHide) ...[
                  const SizedBox(height: 12),
                  Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      if (primary != null)
                        FilledButton.icon(
                          key: ValueKey('session-${primary.name}'),
                          onPressed: action(primary),
                          icon: Icon(primary.icon),
                          label: Text(
                            primary == SessionAction.connect &&
                                    status.phase == SessionPhase.failure
                                ? '重试连接'
                                : primary.label,
                          ),
                        ),
                      if (status.canShowHide)
                        OutlinedButton.icon(
                          key: ValueKey('session-${previewAction.name}'),
                          onPressed: action(previewAction),
                          icon: Icon(previewAction.icon),
                          label: Text(previewAction.label),
                        ),
                    ],
                  ),
                ],
                if (status.canShowHide) ...[
                  const SizedBox(height: 7),
                  Text(
                    '隐藏预览只收起窗口，不会断开或停止任务。',
                    style: t.textTheme.bodySmall?.copyWith(color: titleColor),
                  ),
                ],
              ],
            ),
          ),
        ),
        const SizedBox(height: 10),
        Wrap(
          alignment: WrapAlignment.spaceBetween,
          runSpacing: 5,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Text(
              status.refreshing ? '$timestamp · 正在刷新' : timestamp,
              style: t.textTheme.bodySmall,
            ),
            TextButton.icon(
              key: const ValueKey('session-refresh'),
              onPressed: status.refreshing ? null : onRefresh,
              icon: const Icon(Icons.refresh_rounded),
              label: const Text('刷新子会话状态'),
            ),
          ],
        ),
        if (status.readError case final error?) ...[
          info('状态读取失败', SelectableText(error)),
          const SizedBox(height: 10),
        ],
        if (status.fresh &&
            status.supported &&
            status.configured &&
            status.helperReady) ...[
          const SizedBox(height: 4),
          info(
            '连接步骤',
            Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                LinearProgressIndicator(
                  value: status.progress,
                  minHeight: 4,
                  borderRadius: BorderRadius.circular(9),
                  semanticsLabel: '子会话连接进度',
                ),
                const SizedBox(height: 9),
                Wrap(
                  spacing: 12,
                  runSpacing: 5,
                  children: [
                    step(context, 'Windows 已启用', status.enabled),
                    step(context, '独立桌面已连接', status.progress >= 2 / 3),
                    step(context, '执行器已上线', isReady),
                  ],
                ),
              ],
            ),
          ),
        ],
        const SizedBox(height: 12),
        LayoutBuilder(
          builder: (context, constraints) {
            final a = info(
              '会话与心跳',
              values([
                ('会话 ID', status.sessionId?.toString() ?? '—'),
                (
                  '控制器',
                  now == null
                      ? '—'
                      : status.controllerLive
                      ? '在线'
                      : '未确认在线',
                ),
                if (ChildSessionStatus.positiveInt(status.raw['width'])
                    case final width?)
                  if (ChildSessionStatus.positiveInt(status.raw['height'])
                      case final height?)
                    ('配置分辨率', '$width × $height'),
                (
                  '执行器上次心跳',
                  status.heartbeat == null ? '—' : stamp(status.heartbeat!),
                ),
                if (status.controllerHeartbeat case final seen?)
                  ('控制器上次回执', stamp(seen)),
                (
                  '预览',
                  preview == null
                      ? '—'
                      : preview
                      ? '已打开'
                      : '已隐藏',
                ),
              ]),
            );
            final b = info(
              '子会话任务队列',
              Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  values([
                    ('已分配', now == null ? '—' : '${status.assigned}'),
                    ('待执行 (含重试)', now == null ? '—' : '${status.queued}'),
                    ('检查或运行中', now == null ? '—' : '${status.active}'),
                  ]),
                  if (status.fresh && status.maintenancePaused)
                    const Text('维护模式已暂停领取。更新结束后，回到任务页恢复。'),
                  Text(
                    !status.fresh
                        ? '队列状态尚未刷新。'
                        : status.exactCounts
                        ? '仅统计子会话队列，不含主执行器。'
                        : '队列计数按最近记录统计。',
                    style: t.textTheme.bodySmall,
                  ),
                  const SizedBox(height: 8),
                  Wrap(
                    spacing: 8,
                    runSpacing: 4,
                    children: [
                      TextButton.icon(
                        key: const ValueKey('session-jobs'),
                        onPressed: onJobs,
                        icon: const Icon(Icons.playlist_play_rounded),
                        label: const Text('查看子会话任务'),
                      ),
                      TextButton.icon(
                        key: const ValueKey('session-runs'),
                        onPressed: onRuns,
                        icon: const Icon(Icons.history_rounded),
                        label: const Text('子会话运行记录'),
                      ),
                    ],
                  ),
                ],
              ),
            );
            return constraints.maxWidth < 680
                ? Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [a, const SizedBox(height: 10), b],
                  )
                : Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Expanded(child: a),
                      const SizedBox(width: 12),
                      Expanded(child: b),
                    ],
                  );
          },
        ),
        if (status.hasSessionControl) ...[
          const SizedBox(height: 12),
          info(
            '结束连接',
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  status.busy
                      ? '有任务正在检查或运行。等待结束后才能断开。'
                      : '断开会结束独立桌面的连接，还没开始的任务将等待重连或到期。只想收起窗口，请隐藏预览。',
                ),
                const SizedBox(height: 8),
                OutlinedButton.icon(
                  key: const ValueKey('session-disconnect'),
                  onPressed: action(SessionAction.disconnect),
                  icon: Icon(SessionAction.disconnect.icon),
                  label: Text(SessionAction.disconnect.label),
                ),
              ],
            ),
          ),
        ],
      ],
    );
  }

  Widget step(BuildContext context, String label, bool done) => Row(
    mainAxisSize: MainAxisSize.min,
    children: [
      Icon(
        done ? Icons.check_circle_outline : Icons.radio_button_unchecked,
        size: 16,
        color: done
            ? Theme.of(context).colorScheme.primary
            : Theme.of(context).colorScheme.onSurfaceVariant,
      ),
      const SizedBox(width: 5),
      Text(label),
    ],
  );
}
