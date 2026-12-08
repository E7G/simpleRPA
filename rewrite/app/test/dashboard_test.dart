import 'dart:convert';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:simplerpa/main.dart';

void main() {
  const payload = {
    'jobs': [
      {'id': 'reward', 'name': '日常领取', 'location': 'child_session'},
      {'id': 'local', 'name': '本机任务', 'location': 'host'},
    ],
    'runs': [],
    'child_session': {
      'supported': true,
      'configured': true,
      'helper_ready': true,
      'enabled': true,
      'controller_live': true,
      'agent_ready': true,
      'session_id': 4,
      'preview': false,
      'state': 'connected',
      'width': 1280,
      'height': 800,
    },
  };

  testWidgets('shows independent session and filters assigned jobs', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1280, 920);
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final commands = <List<String>>[];
    await tester.pumpWidget(
      MaterialApp(
        home: Dashboard(
          engine: '',
          config: '',
          engineCall: (arguments) async {
            commands.add(arguments);
            return jsonEncode(payload);
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('本机任务'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('navigation-子会话')));
    await tester.pumpAndSettle();
    expect(find.text('子会话已就绪'), findsOneWidget);
    await tester.tap(find.text('打开预览'));
    await tester.pumpAndSettle();
    expect(
      commands.any((command) => command.join(' ') == 'session preview'),
      isTrue,
    );
    await tester.tap(find.text('查看子会话任务'));
    await tester.pumpAndSettle();
    expect(find.text('日常领取'), findsOneWidget);
    expect(find.text('本机任务'), findsNothing);
    expect(tester.takeException(), isNull);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('keeps the session controls usable in a narrow window', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(390, 780);
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await tester.pumpWidget(
      MaterialApp(
        home: Dashboard(
          engine: '',
          config: '',
          engineCall: (_) async => jsonEncode(payload),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('navigation-子会话')));
    await tester.pumpAndSettle();
    expect(find.text('Windows 子会话'), findsOneWidget);
    expect(find.text('打开预览'), findsOneWidget);
    expect(tester.takeException(), isNull);
    await tester.pumpWidget(const SizedBox.shrink());
  });
}
