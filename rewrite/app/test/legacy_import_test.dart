import 'dart:convert';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:simplerpa/main.dart';

const oldQueue = r'C:\测试 素材\日常.scripts.json';
const oldRegistry = r'C:\测试 素材\launch_commands.json';
const checkArgs = ['import-legacy', oldQueue, '--location', 'child-session'];

class FakeWorker {
  FakeWorker({
    this.errors = const [],
    this.needsLaunch = false,
    this.offline = false,
  });

  final List<List<String>> calls = [];
  final List<String> errors;
  final bool needsLaunch;
  bool offline;
  bool saved = false;
  String location = 'child_session';
  bool staleSave = false;
  Map<String, String>? schedule;

  Iterable<List<String>> get imports =>
      calls.where((c) => c.first == 'import-legacy');

  Future<String> call(List<String> args) async {
    calls.add(List.of(args));
    if (args.first == 'legacy-commands') {
      return jsonEncode({
        'commands': [
          {
            'id': 'old-01',
            'name': '旧启动器',
            'state': 'needs_approval',
            'suggested_exe': r'C:\测试 素材\launcher.exe',
            'suggested_args': ['--workspace', '工作 区'],
            'delay_after_launch': 2,
          },
        ],
        'errors': <String>[],
      });
    }
    if (args.first == 'import-legacy') {
      final isApply = args.contains('--apply');
      final skip = args.contains('--skip-launch');
      final approved = args.contains('--approve-launch');
      final bad =
          errors.isNotEmpty ||
          (needsLaunch && !skip && !approved) ||
          (isApply && staleSave);
      if (isApply && !bad) saved = true;
      return jsonEncode({
        'revision': 'rev-verified',
        'ready': !bad,
        'applied': saved && isApply,
        'source': oldQueue,
        'source_kind': 'queue',
        'job_id': 'migrated',
        'name': '迁移来的日常',
        'target_title': '旧客户端',
        'location': 'child_session',
        'speed': 1.25,
        'repeat': 2,
        'entries': [
          {
            'index': 0,
            'name': '载入配置',
            'path': 'one.rpa.json',
            'enabled': true,
            'repeat': 2,
            'delay_before': 0.5,
          },
          {
            'index': 1,
            'name': '领取日常',
            'path': 'two.rpa.json',
            'enabled': true,
            'repeat': 1,
            'delay_before': 1.25,
          },
        ],
        'launch': {
          'state': !needsLaunch
              ? 'none'
              : approved
              ? 'approved'
              : skip
              ? 'skipped'
              : 'needs_approval',
          if (needsLaunch) 'reason': '旧配置是命令行，必须选择审批或跳过。',
          if (needsLaunch) 'suggested_exe': r'C:\测试 素材\launcher.exe',
          if (needsLaunch) 'suggested_args': ['--workspace', '工作 区'],
          if (needsLaunch) 'delay_after_launch': 2,
        },
        'errors': [
          ...errors,
          if (needsLaunch && !skip && !approved) '旧启动命令尚未确认。',
          if (isApply && staleSave) '源文件已更改，请重新检查。',
        ],
        'warnings': <String>[],
      });
    }
    if (args.first == 'schedule') {
      schedule = args.contains('--off')
          ? null
          : {'time': args[3], 'timezone': args[5]};
      return '';
    }
    if (args.first == 'enqueue') return '';
    if (args.first == 'status') {
      return jsonEncode({
        'jobs': [
          if (saved)
            {
              'id': 'migrated',
              'name': '迁移来的日常',
              'location': location,
              'schedule': schedule,
            },
        ],
        'runs': [],
        'child_session': {
          'agent_ready': !offline,
          'configured': true,
          'enabled': true,
        },
        'maintenance': {'paused': false, 'drained': false, 'in_flight': 0},
      });
    }
    throw StateError('Unexpected call: $args');
  }
}

Finder key(String value) => find.byKey(ValueKey(value));

Future<void> click(WidgetTester t, Finder finder) async {
  await t.ensureVisible(finder);
  await t.pumpAndSettle();
  await t.tap(finder);
  await t.pumpAndSettle();
}

Future<void> render(
  WidgetTester t,
  FakeWorker worker, {
  bool withRegistry = false,
  double width = 1160,
}) async {
  t.view.devicePixelRatio = 1;
  t.view.physicalSize = Size(width, 1100);
  addTearDown(t.view.resetDevicePixelRatio);
  addTearDown(t.view.resetPhysicalSize);
  await t.pumpWidget(
    MaterialApp(
      home: Dashboard(
        engine: '',
        config: 'config/local.json',
        engineCall: worker.call,
        legacyPicker: () async => oldQueue,
        launchPicker: () async => oldRegistry,
      ),
    ),
  );
  await t.pumpAndSettle();
  await click(
    t,
    key(withRegistry ? 'open-legacy-launch' : 'open-legacy-import'),
  );
}

Future<void> choose(WidgetTester t) async {
  await click(t, key('legacy-browse'));
  expect(t.widget<TextField>(key('legacy-source')).controller!.text, oldQueue);
}

Future<void> finish(WidgetTester t) async {
  expect(t.takeException(), isNull);
  await t.pumpWidget(const SizedBox.shrink());
}

void main() {
  testWidgets('reports missing path and material diagnostics without saving', (
    t,
  ) async {
    final worker = FakeWorker(errors: ['缺少模板：日常素材.webp', '领取日常：无法读取脚本']);
    await render(t, worker, width: 395);
    await click(t, key('legacy-continue'));
    expect(find.textContaining('请选择 .rpa.json'), findsOneWidget);
    expect(worker.imports, isEmpty);
    await choose(t);
    await click(t, key('legacy-continue'));
    expect(find.textContaining('缺少模板：日常素材.webp'), findsOneWidget);
    expect(find.textContaining('无法读取脚本'), findsOneWidget);
    expect(t.widget<FilledButton>(key('legacy-save')).onPressed, isNull);
    await click(t, find.byTooltip('取消导入'));
    expect(worker.imports.single, checkArgs);
    expect(worker.saved, isFalse);
    await finish(t);
  });

  testWidgets(
    'chooses to skip blocked legacy startup without silently translating it',
    (t) async {
      final worker = FakeWorker(needsLaunch: true);
      await render(t, worker);
      await choose(t);
      await click(t, key('legacy-continue'));
      expect(find.textContaining('旧启动命令尚未确认'), findsOneWidget);
      expect(t.widget<FilledButton>(key('legacy-save')).onPressed, isNull);
      await click(t, key('legacy-launch-skip'));
      await click(t, key('legacy-check'));
      expect(worker.imports.last, [...checkArgs, '--skip-launch']);
      expect(t.widget<FilledButton>(key('legacy-save')).onPressed, isNotNull);
      // Cancel after validation, before persistence.
      await click(t, find.byTooltip('取消导入'));
      expect(worker.imports.where((v) => v.contains('--apply')), isEmpty);
      await finish(t);
    },
  );

  testWidgets(
    'binds chosen registry entry; approves only exact structured argv',
    (t) async {
      final worker = FakeWorker(needsLaunch: true);
      await render(t, worker, withRegistry: true);
      await choose(t);
      await click(t, key('legacy-command-browse'));
      expect(worker.calls, contains(equals(['legacy-commands', oldRegistry])));
      await click(t, key('legacy-command-id'));
      await click(t, find.text('旧启动器 · 有转换建议').last);
      await click(t, key('legacy-continue'));
      final selected = [
        ...checkArgs,
        '--legacy-command-file=$oldRegistry',
        '--legacy-command-id=old-01',
      ];
      expect(worker.imports.last, selected);
      await click(t, key('legacy-launch-helper'));
      await click(t, find.text('填入建议后检查'));
      await click(t, key('legacy-check'));
      expect(find.textContaining('勾选明确授权'), findsOneWidget);
      expect(worker.imports.length, 1);
      await t.scrollUntilVisible(
        key('legacy-launch-approval'),
        200,
        scrollable: find.byType(Scrollable).first,
      );
      await click(t, key('legacy-launch-approval'));
      await click(t, key('legacy-check'));
      final approved = [
        ...selected,
        r'--launch-exe=C:\测试 素材\launcher.exe',
        '--launch-arg=--workspace',
        '--launch-arg=工作 区',
        '--approve-launch',
      ];
      expect(worker.imports.last, approved);
      await click(t, key('legacy-save'));
      expect(worker.imports.last, [
        ...approved,
        '--apply',
        '--expected-revision',
        'rev-verified',
      ]);
      expect(worker.calls.where((v) => v.first == 'enqueue'), isEmpty);
      await finish(t);
    },
  );

  testWidgets(
    'saves reviewed target, sets validated schedule, and enqueues only on request',
    (t) async {
      final worker = FakeWorker();
      await render(t, worker);
      await choose(t);
      await click(t, key('legacy-continue'));
      expect(find.textContaining('检查通过'), findsOneWidget);
      await t.enterText(key('legacy-target'), '我的子会话目标');
      await t.pumpAndSettle();
      expect(t.widget<FilledButton>(key('legacy-save')).onPressed, isNull);
      await click(t, key('legacy-check'));
      final checked = [...checkArgs, '--title=我的子会话目标'];
      expect(worker.imports.last, checked);
      await click(t, key('legacy-save'));
      expect(worker.imports.last, [
        ...checked,
        '--apply',
        '--expected-revision',
        'rev-verified',
      ]);
      expect(find.text('已保存任务'), findsOneWidget);
      expect(
        worker.calls.where(
          (v) => v.first == 'enqueue' || v.first == 'schedule',
        ),
        isEmpty,
      );
      await click(t, key('legacy-schedule'));
      await t.enterText(key('daily-time'), '25:90');
      await click(t, key('daily-confirm'));
      expect(find.text('请输入有效的时间，如 07:00'), findsOneWidget);
      expect(worker.calls.where((v) => v.first == 'schedule'), isEmpty);
      await t.enterText(key('daily-time'), '08:30');
      await click(t, find.text('UTC').last);
      await click(t, key('daily-confirm'));
      expect(
        worker.calls,
        contains(
          equals([
            'schedule',
            'migrated',
            '--time',
            '08:30',
            '--timezone',
            'UTC',
          ]),
        ),
      );
      expect(find.text('每天 08:30 · UTC'), findsOneWidget);
      await click(t, key('legacy-run'));
      expect(
        worker.calls,
        contains(
          equals([
            'enqueue',
            'migrated',
            '--require-location',
            'child-session',
          ]),
        ),
      );
      expect(find.textContaining('已加入 Windows 子会话队列'), findsOneWidget);
      await click(t, find.text('回到任务').last);
      expect(find.text('迁移来的日常'), findsOneWidget);
      await finish(t);
    },
  );

  testWidgets(
    'stale save remains blocked; no execution when session disconnected or task moved',
    (t) async {
      final worker = FakeWorker(offline: true)..staleSave = true;
      await render(t, worker);
      await choose(t);
      await click(t, key('legacy-continue'));
      await click(t, key('legacy-save'));
      expect(find.textContaining('源文件已更改'), findsOneWidget);
      expect(t.widget<FilledButton>(key('legacy-save')).onPressed, isNull);
      expect(worker.saved, isFalse);
      worker.staleSave = false;
      await click(t, key('legacy-check'));
      await click(t, key('legacy-save'));
      expect(find.textContaining('不会退回主桌面'), findsOneWidget);
      expect(t.widget<FilledButton>(key('legacy-run')).onPressed, isNull);
      worker.offline = false;
      await click(t, find.text('刷新执行器状态'));
      expect(t.widget<FilledButton>(key('legacy-run')).onPressed, isNotNull);
      worker.location = 'host';
      await click(t, key('legacy-run'));
      expect(find.textContaining('未发送命令'), findsOneWidget);
      expect(worker.calls.where((v) => v.first == 'enqueue'), isEmpty);
      await finish(t);
    },
  );
}
