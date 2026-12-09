import 'dart:convert';
import 'dart:io';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:simplerpa/catalog.dart';
import 'package:simplerpa/main.dart';

const base = <String, dynamic>{
  'jobs': <Object>[],
  'runs': <Object>[],
  'child_session': <String, Object>{},
};
const better = {
  'game': '原神',
  'id': 'BetterGI',
  'program': 'BetterGI.exe',
  'args': ['startOneDragon'],
  'url': 'https://github.com/babalae/better-genshin-impact',
};
Future<void> render(
  WidgetTester t,
  EngineCall call, {
  double width = 1100,
}) async {
  t.view.devicePixelRatio = 1;
  t.view.physicalSize = Size(width, 970);
  addTearDown(t.view.resetDevicePixelRatio);
  addTearDown(t.view.resetPhysicalSize);
  await t.pumpWidget(
    MaterialApp(
      home: Dashboard(
        engine: '',
        config: 'config/local.json',
        engineCall: call,
        catalogLoader: () async =>
            File('assets/projects.json').readAsStringSync(),
      ),
    ),
  );
  await t.pumpAndSettle();
}

Future<void> tab(WidgetTester t, String name) async {
  await t.tap(find.byKey(ValueKey('navigation-$name')));
  await t.pumpAndSettle();
}

Future<void> finish(WidgetTester t) async {
  expect(t.takeException(), isNull);
  await t.pumpWidget(const SizedBox.shrink());
}

void main() {
  test('drafts match the Rust config schema; no implicit host execution', () {
    final catalog = draftJob(
      project: better,
      id: 'better-daily',
      name: '日常',
      path: r'C:\Apps\Better GI',
      arguments: '',
    );
    expect(catalog['schedule'], isNull);
    expect(catalog['location'], 'child_session');
    expect(catalog['action'], {
      'kind': 'catalog',
      'project': 'BetterGI',
      'install': r'C:\Apps\Better GI',
    });
    final custom = draftJob(
      project: null,
      id: 'adapter',
      name: '适配器',
      path: 'C:/Apps/python.exe',
      arguments: '["-u","C:/My Scripts/daily.py","账号 A","a&b"]',
      workingDirectory: 'C:/My Scripts',
    );
    expect(custom['action'], {
      'kind': 'project',
      'retry_safe': false,
      'command': {
        'program': 'C:/Apps/python.exe',
        'args': ['-u', 'C:/My Scripts/daily.py', '账号 A', 'a&b'],
        'cwd': 'C:/My Scripts',
      },
    });
  });
  test('rejects ambiguous, remote or invalid parameters and ID collisions', () {
    for (final p in [
      'cmd.exe',
      'https://somewhere.invalid/adapter.exe',
      r'\\host\folder\adapter.exe',
      'C:/tool.cmd',
    ]) {
      expect(
        () => draftJob(
          project: null,
          id: 'job',
          name: 'n',
          path: p,
          arguments: '[]',
        ),
        throwsFormatException,
      );
    }
    for (final args in ['[1]', 'foo bar', '{"data":1}', '"bad"']) {
      expect(
        () => draftJob(
          project: null,
          id: 'job',
          name: 'n',
          path: 'C:/tool.exe',
          arguments: args,
        ),
        throwsFormatException,
      );
    }
    expect(
      () => draftJob(
        project: null,
        id: 'job',
        name: 'n',
        path: 'C:/tool.exe',
        arguments: '[]',
        usedIds: {'job'},
      ),
      throwsFormatException,
    );
  });
  for (final (label, wmpf) in [
    ('可选功能未启用', null),
    ('本机端口未就绪', {'port': 62666, 'listening': false}),
    ('本机端口可达', {'port': 62666, 'listening': true}),
  ]) {
    testWidgets('WMPF $label is read-only, requests status only', (t) async {
      final calls = <List<String>>[];
      await render(t, (cmd) async {
        calls.add(cmd);
        return jsonEncode({...base, 'wmpf': wmpf});
      }, width: 390);
      await tab(t, 'WMPF');
      expect(find.text(label), findsOneWidget);
      expect(
        find.text('127.0.0.1:62666'),
        wmpf == null ? findsNothing : findsOneWidget,
      );
      if (wmpf?['listening'] == true)
        expect(find.textContaining('不代表已连接调试器'), findsOneWidget);
      expect(calls.every((v) => v.join(' ') == 'status'), isTrue);
      await finish(t);
    });
  }
  testWidgets('unreachable worker never reports WMPF as disabled', (t) async {
    await render(t, (_) async => throw StateError('missing engine'));
    await tab(t, 'WMPF');
    expect(find.text('状态未知'), findsOneWidget);
    await finish(t);
  });
  testWidgets(
    'searches user catalog without treating a template as installed; generates preset draft',
    (t) async {
      await render(
        t,
        (_) async => jsonEncode({
          ...base,
          'jobs': [
            {
              'id': 'original',
              'name': '旧任务',
              'location': 'child_session',
              'catalog_project': 'BetterGI',
            },
          ],
        }),
      );
      await tab(t, '项目目录');
      expect(find.text('全部 22'), findsOneWidget);
      expect(find.text('启动预设 9'), findsOneWidget);
      await t.enterText(
        find.byKey(const ValueKey('catalog-search')),
        'bettergi',
      );
      await t.pumpAndSettle();
      expect(find.text('原神'), findsOneWidget);
      expect(find.text('已关联任务：旧任务'), findsOneWidget);
      expect(find.text('鸣潮'), findsNothing);
      await t.tap(find.byKey(const ValueKey('catalog-filter-custom')));
      await t.pumpAndSettle();
      expect(find.textContaining('没有匹配的项目'), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('catalog-filter-all')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('catalog-setup-BetterGI')));
      await t.pumpAndSettle();
      await t.tap(find.text('预览配置'));
      await t.pumpAndSettle();
      expect(find.textContaining('请填写本地安装目录'), findsOneWidget);
      await t.enterText(
        find.byKey(const ValueKey('draft-path')),
        'C:/Apps/Better GI',
      );
      await t.tap(find.text('预览配置'));
      await t.pumpAndSettle();
      final preview = t.widget<SelectableText>(
        find.byKey(const ValueKey('draft-json')),
      );
      expect(
        jsonDecode(preview.data!)['action']['install'],
        'C:/Apps/Better GI',
      );
      expect(find.textContaining('不要覆盖已有任务'), findsOneWidget);
      await finish(t);
    },
  );
  testWidgets(
    'maintenance and manual review use exact argv, no automatic replay',
    (t) async {
      var paused = false;
      var reviewed = false;
      final calls = <List<String>>[];
      await render(t, (cmd) async {
        calls.add(cmd);
        if (cmd.join(' ') == 'maintenance pause') paused = true;
        if (cmd.first == 'resolve') reviewed = true;
        return jsonEncode({
          ...base,
          'maintenance': {'paused': paused, 'drained': paused, 'in_flight': 0},
          'reviews': [
            if (!reviewed)
              {
                'job': 'alpha',
                'slot': 'midnight slot',
                'detail': '请核对已点击的页面',
                'updated_at': 1,
                'location': 'child_session',
              },
          ],
        });
      });
      await t.tap(find.byKey(const ValueKey('maintenance-toggle')));
      await t.pumpAndSettle();
      expect(calls.where((v) => v.first == 'maintenance'), isEmpty);
      await t.tap(find.text('确认暂停'));
      await t.pumpAndSettle();
      expect(find.text('维护模式 · 已暂停领取'), findsOneWidget);
      await tab(t, '运行记录');
      await t.tap(
        find.byKey(const ValueKey('review:alpha:midnight slot:skipped')),
      );
      await t.pumpAndSettle();
      await t.tap(find.text('确认标记'));
      await t.pumpAndSettle();
      expect(
        calls,
        contains(
          equals(['resolve', 'alpha', 'midnight slot', '--outcome', 'skipped']),
        ),
      );
      expect(calls.where((v) => v.first == 'enqueue'), isEmpty);
      await finish(t);
    },
  );
}
