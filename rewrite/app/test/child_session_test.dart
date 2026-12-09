import 'dart:async';
import 'dart:convert';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:simplerpa/child_session.dart';
import 'package:simplerpa/main.dart';

final start = DateTime.utc(2026, 12, 9, 7, 1, 2);
const setup = <String, dynamic>{
  'supported': true,
  'configured': true,
  'helper_ready': true,
  'enabled': true,
  'controller_live': false,
  'agent_ready': false,
  'state': 'idle',
  'width': 1280,
  'height': 800,
};
final ready = {
  ...setup,
  'state': 'ready',
  'desired_connected': true,
  'controller_live': true,
  'agent_ready': true,
  'session_id': 4,
  'preview_visible': false,
  'can_disconnect': true,
  'queued_count': 7,
  'in_flight_count': 0,
  'heartbeat_seen_at': 1796800000,
};

class FakeEngine {
  FakeEngine(this.status);
  Map<String, dynamic> status;
  DateTime now = start;
  String? failure;
  Completer<void>? slow;
  void Function(List<String>)? onAction;
  final commands = <List<String>>[];
  final recent = <Map<String, dynamic>>[];
  List<List<String>> get actions =>
      commands.where((cmd) => cmd.first == 'session').toList();

  Future<String> call(List<String> args) async {
    commands.add(List.of(args));
    if (args.first == 'status') {
      if (slow case final current?) await current.future;
      if (failure case final issue?) throw StateError(issue);
      return jsonEncode({
        'child_session': status,
        'jobs': [
          {'id': 'demo', 'name': '已分配任务', 'location': 'child_session'},
          {'id': 'host', 'name': '主执行器任务', 'location': 'host'},
        ],
        'runs': recent,
      });
    }
    onAction?.call(args);
    return '';
  }
}

Finder key(String label) => find.byKey(ValueKey(label));

Future<void> click(WidgetTester t, Finder item) async {
  await t.ensureVisible(item);
  await t.pumpAndSettle();
  await t.tap(item);
  await t.pumpAndSettle();
}

Future<void> render(
  WidgetTester t,
  FakeEngine worker, {
  Size size = const Size(1180, 1050),
}) async {
  t.view.devicePixelRatio = 1;
  t.view.physicalSize = size;
  addTearDown(t.view.resetPhysicalSize);
  addTearDown(t.view.resetDevicePixelRatio);
  await t.pumpWidget(
    MaterialApp(
      home: Dashboard(
        engine: '',
        config: '',
        engineCall: worker.call,
        now: () => worker.now,
      ),
    ),
  );
  await t.pumpAndSettle();
  await click(t, key('navigation-子会话'));
}

Future<void> finish(WidgetTester t) async {
  expect(t.takeException(), isNull);
  await t.pumpWidget(const SizedBox.shrink());
}

void main() {
  test(
    'legacy session IDs/connected reports never imply the worker is available',
    () {
      ChildSessionStatus check(
        Map<String, dynamic> status, [
        Duration age = Duration.zero,
      ]) => ChildSessionStatus(
        raw: status,
        now: start.add(age),
        checkedAt: start,
      );
      final waiting = check({
        ...setup,
        'state': 'connected',
        'session_id': 23,
        'controller_live': true,
        'preview': false,
      });
      expect(waiting.phase, SessionPhase.waitingWorker);
      expect(waiting.allows(SessionAction.connect), isFalse);
      expect(waiting.allows(SessionAction.show), isTrue);
      final oldReady = check({
        ...ready,
        'state': 'connected',
        'preview': false,
        'heartbeat_seen_at': null,
        'agent_seen_at': 1796800000,
      });
      expect(oldReady.phase, SessionPhase.ready);
      expect(oldReady.heartbeat, isNotNull);
      final stale = check(ready, const Duration(seconds: 13));
      expect(stale.phase, SessionPhase.stale);
      expect(SessionAction.values.where(stale.allows), isEmpty);
      final oldUnsupported = check({
        'supported': false,
        'configured': true,
        'platform': 'unsupported',
      });
      expect(oldUnsupported.phase, SessionPhase.unsupported);
    },
  );

  testWidgets(
    'first use separates prerequisite, admin confirmation and login from connect',
    (t) async {
      final engine = FakeEngine({
        ...setup,
        'enabled': false,
        'state': 'disabled',
      });
      await render(t, engine);
      expect(find.text('Windows 子会话尚未启用'), findsOneWidget);
      expect(key('session-connect'), findsNothing);
      expect(key('session-login'), findsNothing);
      await click(t, key('session-enable'));
      expect(engine.actions, isEmpty);
      await click(t, find.text('取消').last);
      expect(engine.actions, isEmpty);
      await click(t, key('session-enable'));
      await click(t, find.text('请求启用'));
      expect(engine.actions, [
        ['session', 'enable'],
      ]);
      expect(find.textContaining('已请求启用'), findsOneWidget);
      expect(t.widget<FilledButton>(key('session-enable')).onPressed, isNull);
      engine.status = setup;
      await click(t, key('session-refresh'));
      expect(key('session-enable'), findsNothing);
      await click(t, key('session-connect'));
      expect(engine.actions.last, ['session', 'connect']);
      expect(t.widget<FilledButton>(key('session-connect')).onPressed, isNull);
      engine.status = {
        ...setup,
        'state': 'auth_required',
        'controller_live': true,
        'desired_connected': true,
        'preview_visible': false,
        'message': 'Windows 要求提供凭据。',
      };
      await click(t, key('session-refresh'));
      expect(find.text('需要处理 Windows 凭据'), findsOneWidget);
      expect(find.textContaining('不收集或保存密码'), findsOneWidget);
      expect(key('session-connect'), findsNothing);
      expect(find.byType(TextField), findsNothing);
      await click(t, key('session-login'));
      expect(engine.actions.last, ['session', 'connect', '--prompt']);
      expect(t.widget<FilledButton>(key('session-login')).onPressed, isNull);
      await finish(t);
    },
  );

  testWidgets(
    'backoff, live desktop without worker, and ready are distinct at narrow width',
    (t) async {
      final engine = FakeEngine({
        ...setup,
        'state': 'reconnecting',
        'controller_live': true,
        'preview_visible': false,
        'desired_connected': true,
        'retry_attempt': 2,
        'retry_after_seconds': 16,
        'message': 'Windows 连接暂时中断。',
      });
      await render(t, engine, size: const Size(380, 770));
      expect(find.text('正在等待重连'), findsOneWidget);
      expect(find.textContaining('下次尝试约 16 秒后'), findsOneWidget);
      expect(key('session-connect'), findsNothing);
      expect(key('session-login'), findsNothing);
      engine.status = {
        ...ready,
        'state': 'waiting_worker',
        'agent_ready': false,
        'message': '正在等待子会话工作进程。',
      };
      await click(t, key('session-refresh'));
      expect(find.text('桌面已连接，执行器尚未就绪'), findsOneWidget);
      expect(find.text('子会话已就绪'), findsNothing);
      expect(key('session-show'), findsOneWidget);
      engine.status = ready;
      await click(t, key('session-refresh'));
      expect(find.text('子会话已就绪'), findsOneWidget);
      expect(find.text('执行器上次心跳'), findsOneWidget);
      expect(find.text('7'), findsOneWidget);
      expect(find.text('4'), findsOneWidget);
      await finish(t);
    },
  );

  testWidgets(
    'preview hide never disconnects; disconnect is confirmed and rechecks busy state',
    (t) async {
      final engine = FakeEngine(ready);
      engine.onAction = (a) {
        if (a[1] == 'preview')
          engine.status = {...ready, 'preview_visible': true};
        if (a[1] == 'hide') engine.status = ready;
        if (a[1] == 'disconnect')
          engine.status = {
            ...ready,
            'state': 'disconnecting',
            'agent_ready': false,
            'can_disconnect': false,
          };
      };
      await render(t, engine);
      await click(t, key('session-show'));
      expect(engine.actions.last, ['session', 'preview']);
      await click(t, key('session-hide'));
      expect(engine.actions.last, ['session', 'hide']);
      expect(key('session-hide'), findsNothing);
      await click(t, key('session-disconnect'));
      await click(t, find.text('取消').last);
      expect(engine.actions.where((c) => c.contains('disconnect')), isEmpty);
      await click(t, key('session-disconnect'));
      engine.status = {
        ...ready,
        'busy': true,
        'in_flight_count': 1,
        'can_disconnect': false,
      };
      await click(t, find.text('确认断开'));
      expect(engine.actions.where((c) => c.contains('disconnect')), isEmpty);
      expect(find.textContaining('未发送断开请求'), findsOneWidget);
      expect(
        t.widget<OutlinedButton>(key('session-disconnect')).onPressed,
        isNull,
      );
      engine.status = ready;
      await click(t, key('session-refresh'));
      await click(t, key('session-disconnect'));
      await click(t, find.text('确认断开'));
      expect(engine.actions.last, ['session', 'disconnect']);
      expect(find.text('正在断开子会话'), findsOneWidget);
      expect(key('session-connect'), findsNothing);
      await finish(t);
    },
  );

  testWidgets(
    'locks live controls on failed or stalled status reads, then recovers',
    (t) async {
      final engine = FakeEngine(ready);
      await render(t, engine);
      engine.failure = '控制器状态文件暂不可读';
      await click(t, key('session-refresh'));
      expect(find.text('子会话状态未确认'), findsOneWidget);
      expect(find.textContaining('状态文件暂不可读'), findsOneWidget);
      expect(key('session-show'), findsNothing);
      engine.failure = null;
      await click(t, key('session-refresh'));
      expect(find.text('子会话已就绪'), findsOneWidget);
      engine.slow = Completer<void>();
      engine.now = start.add(const Duration(seconds: 13));
      await t.pump(const Duration(seconds: 3));
      await t.pump(const Duration(seconds: 3));
      expect(find.text('子会话状态未确认'), findsOneWidget);
      expect(key('session-show'), findsNothing);
      expect(
        t.widget<OutlinedButton>(key('session-disconnect')).onPressed,
        isNull,
      );
      engine.slow!.complete();
      engine.slow = null;
      await t.pumpAndSettle();
      expect(find.text('子会话已就绪'), findsOneWidget);
      expect(engine.actions, isEmpty);
      await finish(t);
    },
  );
}
