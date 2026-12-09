import 'dart:async';
import 'dart:convert';
import 'dart:io';

// Use SDK Material for compatibility with earlier desktop Flutter releases.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'catalog.dart';
import 'daily_schedule.dart';
import 'legacy_import.dart';

typedef Json = Map<String, dynamic>;
typedef EngineCall = Future<String> Function(List<String> arguments);

void main(List<String> arguments) {
  final executable = Platform.isWindows ? 'simplerpa.exe' : 'simplerpa';
  final bundled = File(Platform.resolvedExecutable).parent;
  final siblingEngine = File.fromUri(bundled.uri.resolve(executable));
  final siblingConfig = File.fromUri(bundled.uri.resolve('config/local.json'));
  final engine = arguments.isNotEmpty
      ? arguments[0]
      : Platform.environment['SIMPLERPA_ENGINE'] ??
            (siblingEngine.existsSync() ? siblingEngine.path : executable);
  final config = arguments.length > 1
      ? arguments[1]
      : Platform.environment['SIMPLERPA_CONFIG'] ??
            (siblingConfig.existsSync()
                ? siblingConfig.path
                : 'config/local.json');
  runApp(RpaApp(engine: engine, config: config));
}

class RpaApp extends StatelessWidget {
  const RpaApp({super.key, required this.engine, required this.config});
  final String engine;
  final String config;

  @override
  Widget build(BuildContext context) {
    ThemeData theme(Brightness brightness) {
      final colors = ColorScheme.fromSeed(
        seedColor: const Color(0xFF3269DD),
        brightness: brightness,
      );
      return ThemeData(
        colorScheme: colors,
        useMaterial3: true,
        cardTheme: CardThemeData(
          elevation: 0,
          margin: EdgeInsets.zero,
          color: colors.surfaceContainerLow,
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(16),
            side: BorderSide(color: colors.outlineVariant),
          ),
        ),
        inputDecorationTheme: InputDecorationTheme(
          filled: true,
          fillColor: colors.surfaceContainerLowest,
          border: OutlineInputBorder(borderRadius: BorderRadius.circular(12)),
        ),
      );
    }

    return MaterialApp(
      title: 'simpleRPA',
      debugShowCheckedModeBanner: false,
      theme: theme(Brightness.light),
      darkTheme: theme(Brightness.dark),
      home: Dashboard(engine: engine, config: config),
    );
  }
}

class Dashboard extends StatefulWidget {
  const Dashboard({
    super.key,
    required this.engine,
    required this.config,
    this.engineCall,
    this.catalogLoader,
    this.legacyPicker,
    this.launchPicker,
  });
  final String engine;
  final String config;
  final EngineCall? engineCall;
  final Future<String> Function()? catalogLoader;
  final LegacyPicker? legacyPicker;
  final LegacyPicker? launchPicker;

  @override
  State<Dashboard> createState() => _DashboardState();
}

class _DashboardState extends State<Dashboard> {
  Json snapshot = {};
  String? error;
  bool refreshing = false;
  bool mutating = false;
  int page = 0;
  String taskSearch = '';
  String taskLocation = 'all';
  String runFilter = 'all';
  final search = TextEditingController();
  Timer? timer;
  late final Future<List<Json>> projects =
      (widget.catalogLoader?.call() ??
              rootBundle.loadString('assets/projects.json'))
          .then((source) => (jsonDecode(source) as List).cast<Json>());

  @override
  void initState() {
    super.initState();
    refresh();
    timer = Timer.periodic(const Duration(seconds: 3), (_) => refresh());
  }

  @override
  void dispose() {
    timer?.cancel();
    search.dispose();
    super.dispose();
  }

  Future<String> command(List<String> arguments) async {
    if (widget.engineCall case final call?) return call(arguments);
    late Process process;
    try {
      process = await Process.start(widget.engine, [
        '--config',
        widget.config,
        ...arguments,
      ], runInShell: false);
    } on ProcessException catch (failure) {
      throw StateError(
        '无法启动 Rust 执行器：${widget.engine}。请使用完整试用包或检查 SIMPLERPA_ENGINE。\n${failure.message}',
      );
    }
    // Drain both pipes immediately. A slow status request must not leave a
    // subprocess running after the UI times out; never retry mutations here.
    final output = process.stdout
        .transform(const Utf8Decoder(allowMalformed: true))
        .join();
    final errors = process.stderr
        .transform(const Utf8Decoder(allowMalformed: true))
        .join();
    final results =
        await Future.wait<Object>([process.exitCode, output, errors]).timeout(
          const Duration(seconds: 20),
          onTimeout: () {
            process.kill();
            throw TimeoutException(
              arguments.first == 'status'
                  ? '状态查询超时，请检查执行器后刷新。'
                  : '操作回执超时。请先刷新状态再决定是否重试。',
            );
          },
        );
    final code = results[0] as int;
    if (code != 0) {
      final detail = (results[2] as String).trim();
      throw StateError(detail.isEmpty ? 'Rust 执行器退出（$code）' : detail);
    }
    return results[1] as String;
  }

  Future<void> refresh() async {
    if (refreshing) return;
    refreshing = true;
    try {
      final result = jsonDecode(await command(['status'])) as Json;
      if (mounted)
        setState(() {
          snapshot = result;
          error = null;
        });
    } catch (failure) {
      if (mounted) setState(() => error = failure.toString());
    } finally {
      refreshing = false;
    }
  }

  Future<void> change(List<String> arguments, String notice) async {
    if (mutating) return;
    setState(() => mutating = true);
    try {
      await command(arguments);
      if (mounted) showNotice(notice);
      await refresh();
    } catch (failure) {
      if (mounted) {
        await showDialog<void>(
          context: context,
          builder: (context) => AlertDialog(
            title: const Text('操作失败'),
            content: SingleChildScrollView(
              child: SelectableText(failure.toString()),
            ),
            actions: [
              TextButton(
                onPressed: () => Navigator.pop(context),
                child: const Text('关闭'),
              ),
            ],
          ),
        );
      }
    } finally {
      if (mounted) setState(() => mutating = false);
    }
  }

  void showNotice(String notice) {
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(notice)));
  }

  List<Json> rows(String name) => (snapshot[name] as List? ?? []).cast<Json>();

  Json get child => snapshot['child_session'] as Json? ?? {};
  bool get childReady => child['agent_ready'] == true;
  bool get childConfigured => child['configured'] == true;
  bool get childBusy => rows('runs').any(
    (run) =>
        run['location'] == 'child_session' &&
        ['checking', 'running'].contains(run['state']),
  );

  static const tabs = [
    ('任务', Icons.space_dashboard_outlined, Icons.space_dashboard_rounded),
    ('子会话', Icons.desktop_windows_outlined, Icons.desktop_windows_rounded),
    ('运行记录', Icons.history_rounded, Icons.history_rounded),
    ('项目目录', Icons.grid_view_outlined, Icons.grid_view_rounded),
    ('WMPF', Icons.developer_mode_rounded, Icons.developer_mode_rounded),
  ];

  void select(int next) => setState(() => page = next);

  @override
  Widget build(BuildContext context) {
    final wmpf = snapshot['wmpf'] as Json?;
    const sections = tabs;
    final selected = page.clamp(0, sections.length - 1);
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final width = MediaQuery.sizeOf(context).width;
    final side = width >= 800;
    final expanded = width >= 1050;
    return Scaffold(
      backgroundColor: colors.surface,
      bottomNavigationBar: side
          ? null
          : NavigationBar(
              selectedIndex: selected,
              onDestinationSelected: select,
              destinations: [
                for (final (label, icon, active) in sections)
                  NavigationDestination(
                    key: ValueKey('navigation-$label'),
                    icon: Icon(icon),
                    selectedIcon: Icon(active),
                    label: label,
                  ),
              ],
            ),
      body: SafeArea(
        child: Row(
          children: [
            if (side)
              DecoratedBox(
                decoration: BoxDecoration(
                  color: colors.surfaceContainerLow,
                  border: Border(
                    right: BorderSide(color: colors.outlineVariant),
                  ),
                ),
                child: SizedBox(
                  width: expanded ? 212 : 72,
                  child: Column(
                    children: [
                      Padding(
                        padding: const EdgeInsets.fromLTRB(16, 25, 16, 29),
                        child: Row(
                          children: [
                            Container(
                              width: 38,
                              height: 38,
                              decoration: BoxDecoration(
                                color: colors.primary,
                                borderRadius: BorderRadius.circular(11),
                              ),
                              child: Icon(
                                Icons.bolt_rounded,
                                size: 22,
                                color: colors.onPrimary,
                              ),
                            ),
                            if (expanded) ...[
                              const SizedBox(width: 11),
                              Expanded(
                                child: Text(
                                  'simpleRPA',
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: theme.textTheme.titleLarge?.copyWith(
                                    fontWeight: FontWeight.w700,
                                  ),
                                ),
                              ),
                            ],
                          ],
                        ),
                      ),
                      for (var i = 0; i < sections.length; i++)
                        Padding(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 10,
                            vertical: 3,
                          ),
                          child: Tooltip(
                            message: sections[i].$1,
                            child: InkWell(
                              key: ValueKey('navigation-${sections[i].$1}'),
                              borderRadius: BorderRadius.circular(10),
                              onTap: () => select(i),
                              child: AnimatedContainer(
                                duration: const Duration(milliseconds: 140),
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 14,
                                  vertical: 13,
                                ),
                                decoration: BoxDecoration(
                                  color: i == selected
                                      ? colors.primaryContainer
                                      : Colors.transparent,
                                  borderRadius: BorderRadius.circular(10),
                                ),
                                child: Row(
                                  children: [
                                    Icon(
                                      i == selected
                                          ? sections[i].$3
                                          : sections[i].$2,
                                      size: 20,
                                      color: i == selected
                                          ? colors.onPrimaryContainer
                                          : colors.onSurfaceVariant,
                                    ),
                                    if (expanded) ...[
                                      const SizedBox(width: 12),
                                      Text(
                                        sections[i].$1,
                                        style: TextStyle(
                                          color: i == selected
                                              ? colors.onPrimaryContainer
                                              : colors.onSurface,
                                          fontWeight: i == selected
                                              ? FontWeight.w700
                                              : FontWeight.w500,
                                        ),
                                      ),
                                    ],
                                  ],
                                ),
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                ),
              ),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Container(
                    padding: EdgeInsets.symmetric(
                      horizontal: side ? 32 : 18,
                      vertical: 14,
                    ),
                    decoration: BoxDecoration(
                      border: Border(
                        bottom: BorderSide(color: colors.outlineVariant),
                      ),
                    ),
                    child: Row(
                      children: [
                        Expanded(
                          child: Text(
                            side ? sections[selected].$1 : 'simpleRPA',
                            style: theme.textTheme.titleMedium?.copyWith(
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                        if (width > 395)
                          StatusPill(
                            workerActive ? '主执行器在线' : '主执行器离线',
                            good: workerActive,
                          ),
                        const SizedBox(width: 8),
                        if (!workerActive && error == null)
                          IconButton(
                            onPressed: mutating
                                ? null
                                : () => change(['start-worker'], '已请求启动主执行器'),
                            icon: const Icon(Icons.play_circle_outline_rounded),
                            tooltip: '启动主执行器',
                          ),
                        IconButton(
                          onPressed: refresh,
                          icon: const Icon(Icons.refresh_rounded),
                          tooltip: '刷新状态',
                        ),
                      ],
                    ),
                  ),
                  Expanded(
                    child: ListView(
                      key: PageStorageKey<int>(selected),
                      padding: EdgeInsets.fromLTRB(
                        side ? 32 : 18,
                        26,
                        side ? 32 : 18,
                        32,
                      ),
                      children: [
                        if (error case final detail?) ...[
                          Card(
                            color: colors.errorContainer,
                            child: ListTile(
                              leading: const Icon(Icons.error_outline),
                              title: const Text('无法读取执行器状态'),
                              subtitle: SelectableText(detail),
                            ),
                          ),
                          const SizedBox(height: 16),
                        ],
                        if (selected == 0) ...jobs(),
                        if (selected == 1) ...sessionPage(),
                        if (selected == 2) ...runs(),
                        if (selected == 3) projectList(),
                        if (selected == 4) debugger(wmpf),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget heading(String title, [String? description]) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 18),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            title,
            style: theme.textTheme.headlineSmall?.copyWith(
              fontWeight: FontWeight.w700,
              letterSpacing: -0.5,
            ),
          ),
          if (description != null) ...[
            const SizedBox(height: 6),
            Text(
              description,
              style: TextStyle(color: theme.colorScheme.onSurfaceVariant),
            ),
          ],
        ],
      ),
    );
  }

  Widget metric(String title, String value, IconData icon) {
    final theme = Theme.of(context);
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Row(
          children: [
            Container(
              padding: const EdgeInsets.all(10),
              decoration: BoxDecoration(
                color: theme.colorScheme.secondaryContainer,
                borderRadius: BorderRadius.circular(10),
              ),
              child: Icon(
                icon,
                color: theme.colorScheme.onSecondaryContainer,
                size: 21,
              ),
            ),
            const SizedBox(width: 12),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(title, style: theme.textTheme.labelMedium),
                  Text(
                    value,
                    style: theme.textTheme.titleLarge?.copyWith(
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget columns(List<Widget> tiles, {required double minWidth}) {
    return LayoutBuilder(
      builder: (context, constraints) {
        const gap = 12.0;
        final count = ((constraints.maxWidth + gap) / (minWidth + gap))
            .floor()
            .clamp(1, 3);
        final width = (constraints.maxWidth - (count - 1) * gap) / count;
        return Wrap(
          spacing: gap,
          runSpacing: gap,
          children: [
            for (final tile in tiles) SizedBox(width: width, child: tile),
          ],
        );
      },
    );
  }

  List<Widget> sessionPage() {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final supported = child['supported'] == true;
    final helperReady = child['helper_ready'] == true;
    final enabled = child['enabled'] == true;
    final controller = child['controller_live'] == true;
    final preview = child['preview'] == true;
    final id = child['session_id'];
    final state = child['state'] as String?;
    final detail = child['detail'] as String?;
    final affected = rows('jobs')
        .where((job) => job['location'] == 'child_session')
        .length;
    final canConnect = supported && helperReady && enabled && !mutating;
    final isConnecting = controller && state == 'connecting';

    return [
      heading('Windows 子会话', '当前 Windows 账号的独立 RDP 桌面。任务在子会话的执行器里运行。'),
      Container(
        padding: const EdgeInsets.all(24),
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(20),
          gradient: const LinearGradient(
            colors: [Color(0xFF152946), Color(0xFF24436D)],
            begin: Alignment.topLeft,
            end: Alignment.bottomRight,
          ),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Wrap(
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 14,
              runSpacing: 10,
              children: [
                const Icon(
                  Icons.desktop_windows_rounded,
                  color: Color(0xFFAFCFFA),
                  size: 30,
                ),
                Text(
                  childReady
                      ? '子会话已就绪'
                      : isConnecting
                      ? '正在建立子会话'
                      : id != null
                      ? '等待子会话执行器'
                      : '子会话未连接',
                  style: theme.textTheme.headlineSmall?.copyWith(
                    color: Colors.white,
                    fontWeight: FontWeight.bold,
                  ),
                ),
              ],
            ),
            const SizedBox(height: 9),
            Text(
              detail?.isNotEmpty == true ? detail! : '连接后关闭预览，独立桌面可继续运行任务。',
              style: const TextStyle(color: Color(0xFFD7E5F8)),
            ),
            const SizedBox(height: 20),
            Wrap(
              spacing: 9,
              runSpacing: 9,
              children: [
                FilledButton.icon(
                  style: FilledButton.styleFrom(
                    backgroundColor: const Color(0xFFDCEAFF),
                    foregroundColor: const Color(0xFF153157),
                  ),
                  onPressed: !canConnect || childReady || childBusy
                      ? null
                      : () => change(['session', 'connect'], '已请求连接本机子会话'),
                  icon: const Icon(Icons.link_rounded),
                  label: Text(controller ? '重新连接' : '连接子会话'),
                ),
                OutlinedButton.icon(
                  style: OutlinedButton.styleFrom(
                    foregroundColor: Colors.white,
                    disabledForegroundColor: Colors.white38,
                    side: const BorderSide(color: Color(0xFF7793B7)),
                  ),
                  onPressed: !controller || mutating
                      ? null
                      : () => change([
                          'session',
                          preview ? 'hide' : 'preview',
                        ], preview ? '预览已隐藏' : '预览已打开'),
                  icon: Icon(
                    preview
                        ? Icons.visibility_off_outlined
                        : Icons.visibility_outlined,
                  ),
                  label: Text(preview ? '隐藏预览' : '打开预览'),
                ),
              ],
            ),
          ],
        ),
      ),
      const SizedBox(height: 14),
      columns([
        metric('系统子会话', enabled ? '已启用' : '未启用', Icons.settings_outlined),
        metric('会话 ID', id?.toString() ?? '—', Icons.tag_rounded),
        metric('已分配任务', '$affected', Icons.playlist_play_rounded),
      ], minWidth: 205),
      const SizedBox(height: 18),
      if (affected > 0)
        Align(
          alignment: Alignment.centerLeft,
          child: TextButton.icon(
            icon: const Icon(Icons.playlist_play_rounded),
            label: const Text('查看子会话任务'),
            onPressed: () => setState(() {
              taskLocation = 'child_session';
              page = 0;
            }),
          ),
        ),
      Card(
        child: Padding(
          padding: const EdgeInsets.all(18),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                '环境与连接',
                style: theme.textTheme.titleMedium?.copyWith(
                  fontWeight: FontWeight.w700,
                ),
              ),
              const SizedBox(height: 12),
              Wrap(
                spacing: 7,
                runSpacing: 7,
                children: [
                  StatusPill(
                    supported ? 'Windows API 可用' : 'Windows API 不可用',
                    good: supported,
                  ),
                  StatusPill(
                    helperReady ? '控制器已配置' : '控制器未配置',
                    good: helperReady,
                  ),
                  StatusPill(
                    childReady ? '子会话执行器在线' : '子会话执行器离线',
                    good: childReady,
                  ),
                  if (child['width'] != null)
                    StatusPill(
                      '${child['width']} × ${child['height']}',
                      good: false,
                    ),
                ],
              ),
              if (!helperReady)
                Padding(
                  padding: const EdgeInsets.only(top: 12),
                  child: Text(
                    '构建 Windows 控制器后，在配置文件中设置 child_session.helper。',
                    style: TextStyle(color: colors.onSurfaceVariant),
                  ),
                ),
              const SizedBox(height: 12),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  if (!enabled)
                    FilledButton.tonalIcon(
                      onPressed: !supported || !helperReady || mutating
                          ? null
                          : () => change([
                              'session',
                              'enable',
                            ], '请在 Windows 授权提示中确认'),
                      icon: const Icon(Icons.admin_panel_settings_outlined),
                      label: const Text('启用 Windows 子会话'),
                    ),
                  OutlinedButton(
                    onPressed: !canConnect || childReady || childBusy
                        ? null
                        : () => change([
                            'session',
                            'connect',
                            '--prompt',
                          ], '已请求 Windows 凭据提示'),
                    child: const Text('使用 Windows 凭据登录'),
                  ),
                  TextButton.icon(
                    onPressed: !controller || childBusy || mutating
                        ? null
                        : () => change(['session', 'disconnect'], '已请求断开子会话'),
                    icon: const Icon(Icons.link_off_rounded),
                    label: const Text('断开连接'),
                  ),
                ],
              ),
              if (childBusy) const Text('子会话正在执行任务。任务结束后可断开。'),
            ],
          ),
        ),
      ),
    ];
  }

  bool get workerActive {
    final seen = snapshot['worker_seen_at'] as int?;
    if (seen == null) return false;
    return DateTime.now()
            .difference(DateTime.fromMillisecondsSinceEpoch(seen * 1000))
            .inSeconds
            .abs() <
        15;
  }

  Future<void> openLegacyImport({bool showLaunchFile = false}) async {
    final result = await Navigator.push<ImportExit>(
      context,
      MaterialPageRoute(
        builder: (_) => LegacyImportPage(
          call: command,
          filePicker: widget.legacyPicker ?? pickLegacyFile,
          launchPicker: widget.launchPicker ?? pickLaunchCommands,
          showLaunchFile: showLaunchFile,
        ),
      ),
    );
    if (!mounted) return;
    setState(() {
      page = switch (result) {
        ImportExit.session => 1,
        ImportExit.runs => 2,
        _ => 0,
      };
      taskSearch = '';
      taskLocation = 'all';
      search.clear();
    });
    await refresh();
  }

  Widget importCallout() {
    final c = Theme.of(context).colorScheme;
    return Card(
      color: c.primaryContainer,
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Icon(
                  Icons.drive_folder_upload_outlined,
                  color: c.onPrimaryContainer,
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Text(
                    '使用已有的自动化脚本',
                    style: Theme.of(context).textTheme.titleMedium?.copyWith(
                      color: c.onPrimaryContainer,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 6),
            Text(
              '选旧脚本或队列 → 检查素材和目标窗口 → 保存 → 在 Windows 子会话运行或定时。',
              style: TextStyle(color: c.onPrimaryContainer),
            ),
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                FilledButton.icon(
                  key: const ValueKey('open-legacy-import'),
                  icon: const Icon(Icons.upload_file_rounded),
                  onPressed: mutating ? null : openLegacyImport,
                  label: const Text('导入旧脚本 / 队列'),
                ),
                OutlinedButton.icon(
                  key: const ValueKey('open-legacy-launch'),
                  icon: const Icon(Icons.terminal_outlined),
                  onPressed: mutating
                      ? null
                      : () => openLegacyImport(showLaunchFile: true),
                  label: const Text('迁移旧启动命令'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  List<Widget> jobs() {
    final jobs = rows('jobs');
    final recent = rows('runs');
    final queued = recent
        .where(
          (run) => [
            'queued',
            'waiting',
            'checking',
            'running',
          ].contains(run['state']),
        )
        .length;
    final attention = recent
        .where((run) => ['review', 'failed'].contains(run['state']))
        .length;
    final visible = jobs.where((job) {
      final sameLocation =
          taskLocation == 'all' || taskLocation == job['location'];
      return sameLocation &&
          '${job['name']} ${job['id']}'.toLowerCase().contains(taskSearch);
    }).toList();
    return [
      heading('任务总览'),
      importCallout(),
      const SizedBox(height: 16),
      if (snapshot['maintenance']
          case final Map<String, dynamic> maintenance) ...[
        maintenanceCard(maintenance),
        const SizedBox(height: 16),
      ],
      columns([
        metric('已配置任务', '${jobs.length}', Icons.layers_outlined),
        metric('队列与运行中', '$queued', Icons.playlist_play_rounded),
        metric('历史待处理', '$attention', Icons.report_problem_outlined),
      ], minWidth: 205),
      const SizedBox(height: 20),
      TextField(
        controller: search,
        onChanged: (value) =>
            setState(() => taskSearch = value.toLowerCase().trim()),
        decoration: const InputDecoration(
          prefixIcon: Icon(Icons.search_rounded),
          hintText: '搜索任务名称或 ID',
          isDense: true,
        ),
      ),
      const SizedBox(height: 10),
      Wrap(
        spacing: 8,
        runSpacing: 6,
        children: [
          for (final (value, label) in [
            ('all', '全部任务'),
            ('child_session', 'Windows 子会话'),
            ('host', '主执行器'),
          ])
            FilterChip(
              label: Text(label),
              selected: taskLocation == value,
              onSelected: (_) => setState(() => taskLocation = value),
            ),
        ],
      ),
      const SizedBox(height: 14),
      if (jobs.isEmpty && error == null)
        const ListTile(
          title: Text('暂无任务'),
          subtitle: Text('从上方导入旧脚本或队列，无需手改配置文件。'),
        ),
      if (jobs.isNotEmpty && visible.isEmpty)
        const ListTile(title: Text('没有符合筛选条件的任务')),
      columns([for (final job in visible) jobCard(job)], minWidth: 330),
    ];
  }

  Future<bool> confirmAction(String title, String body, String verb) async =>
      await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
          title: Text(title),
          content: Text(body),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context, false),
              child: const Text('取消'),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(context, true),
              child: Text(verb),
            ),
          ],
        ),
      ) ??
      false;

  Widget maintenanceCard(Json state) {
    final paused = state['paused'] == true;
    final drained = state['drained'] == true;
    final count = state['in_flight'] as int? ?? 0;
    final body = paused
        ? (drained
              ? '没有执行中的任务。更新完成后，可恢复领取。'
              : '仍有 $count 个任务在检查或执行；请等待当前任务结束再更新。')
        : '手动更新前可暂停领取新任务。正在执行的任务不会被中断。';
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Icon(
                  paused ? Icons.pause_circle_outline : Icons.update_rounded,
                ),
                const SizedBox(width: 9),
                Expanded(
                  child: Text(
                    paused ? '维护模式 · 已暂停领取' : '维护与更新',
                    style: Theme.of(context).textTheme.titleMedium,
                  ),
                ),
              ],
            ),
            const SizedBox(height: 8),
            Text(body),
            Align(
              alignment: Alignment.centerRight,
              child: TextButton(
                key: const ValueKey('maintenance-toggle'),
                onPressed: mutating || error != null
                    ? null
                    : () async {
                        final ok = await confirmAction(
                          paused ? '恢复领取任务？' : '暂停领取新任务？',
                          paused
                              ? '恢复后，工作进程可领取仍在期限内的排队任务，不会自动重放需要确认的任务。'
                              : '只暂停新领取，正在执行的任务继续完成；不会自动更新程序。',
                          paused ? '确认恢复' : '确认暂停',
                        );
                        if (ok && mounted)
                          await change([
                            'maintenance',
                            paused ? 'resume' : 'pause',
                          ], paused ? '已恢复领取' : '已暂停领取新任务');
                      },
                child: Text(paused ? '恢复领取' : '暂停领取'),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget reviewQueue(List<Json> reviews) {
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              '需要人工确认 · ${reviews.length}',
              style: Theme.of(context).textTheme.titleMedium,
            ),
            const SizedBox(height: 6),
            const Text('请先检查目标程序。以下操作只记录处理结果，不会重放点击或重新启动脚本。'),
            for (final r in reviews) ...[
              const Divider(),
              Text('${r['job']} · ${r['slot']}'),
              if (r['detail'] is String && (r['detail'] as String).isNotEmpty)
                SelectableText(r['detail'] as String),
              Wrap(
                spacing: 8,
                runSpacing: 4,
                children: [
                  for (final (outcome, label) in [
                    ('done', '标为已完成'),
                    ('skipped', '标为已跳过'),
                  ])
                    OutlinedButton(
                      key: ValueKey('review:${r['job']}:${r['slot']}:$outcome'),
                      onPressed: mutating || error != null
                          ? null
                          : () async {
                              final ok = await confirmAction(
                                '$label？',
                                '只改变这条运行记录，不会再次执行 ${r['job']}。',
                                '确认标记',
                              );
                              if (ok && mounted)
                                await change([
                                  'resolve',
                                  r['job'] as String,
                                  r['slot'] as String,
                                  '--outcome',
                                  outcome,
                                ], '运行记录已更新');
                            },
                      child: Text(label),
                    ),
                ],
              ),
            ],
          ],
        ),
      ),
    );
  }

  Widget jobCard(Json job) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final inChild = job['location'] == 'child_session';
    final id = job['id'] as String;
    final active = rows('runs').any(
      (run) =>
          run['job'] == id &&
          ['queued', 'waiting', 'checking', 'running'].contains(run['state']),
    );
    final hostLabel = job['isolated'] == true ? '主执行器 · 需独立运行机' : '主执行器';
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(15),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Icon(
                  inChild
                      ? Icons.desktop_windows_outlined
                      : Icons.memory_rounded,
                  color: colors.primary,
                  size: 21,
                ),
                const SizedBox(width: 9),
                Expanded(
                  child: Text(
                    job['name'] as String,
                    style: theme.textTheme.titleMedium?.copyWith(
                      fontWeight: FontWeight.w700,
                    ),
                    maxLines: 2,
                  ),
                ),
                PopupMenuButton<String>(
                  tooltip: '任务操作',
                  enabled: !mutating,
                  onSelected: (value) {
                    if (value == 'check') {
                      change(['verify', id], '静态检查通过');
                    } else {
                      change(['location', id, value], '执行位置已更新');
                    }
                  },
                  itemBuilder: (_) => [
                    const PopupMenuItem(value: 'check', child: Text('检查配置')),
                    PopupMenuItem(
                      value: 'host',
                      enabled: inChild && !active,
                      child: const Text('移到主执行器'),
                    ),
                    PopupMenuItem(
                      value: 'child-session',
                      enabled: !inChild && !active && childConfigured,
                      child: const Text('移到 Windows 子会话'),
                    ),
                  ],
                ),
              ],
            ),
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                StatusPill(
                  inChild ? 'Windows 子会话' : hostLabel,
                  good: inChild ? childReady : workerActive,
                ),
                if (active) const StatusPill('已在队列', good: false),
              ],
            ),
            const SizedBox(height: 10),
            Text(
              scheduleSummary(job['schedule'] as Json?),
              style: theme.textTheme.bodySmall?.copyWith(
                color: colors.onSurfaceVariant,
              ),
            ),
            const SizedBox(height: 12),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                FilledButton.tonalIcon(
                  onPressed: mutating || active
                      ? null
                      : () => change(['enqueue', id], '已加入队列'),
                  icon: const Icon(Icons.play_arrow_rounded),
                  label: const Text('立即排队'),
                ),
                OutlinedButton(
                  onPressed: mutating ? null : () => editSchedule(job),
                  child: const Text('设置定时'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Future<void> editSchedule(Json job) async {
    final selection = await showDailySchedule(
      context,
      current: job['schedule'] as Json?,
    );
    if (selection == null || !mounted) return;
    await change([
      'schedule',
      job['id'] as String,
      ...selection,
    ], selection.contains('--off') ? '定时已关闭' : '定时已更新');
  }

  String stamp(int seconds) =>
      DateTime.fromMillisecondsSinceEpoch(seconds * 1000)
          .toLocal()
          .toString()
          .split('.')
          .first;

  List<Widget> runs() {
    const labels = {
      'queued': '排队中',
      'waiting': '等待重试',
      'checking': '检查运行条件',
      'running': '执行中',
      'done': '完成',
      'submitted': '已发送，待验证',
      'failed': '失败',
      'review': '需要确认',
      'expired': '已过期',
      'skipped': '已人工跳过',
    };
    final visible = rows('runs').where(
      (run) => switch (runFilter) {
        'active' => [
          'queued',
          'waiting',
          'checking',
          'running',
        ].contains(run['state']),
        'attention' => ['review', 'failed', 'expired'].contains(run['state']),
        'child_session' => run['location'] == 'child_session',
        _ => true,
      },
    );
    final names = {
      for (final job in rows('jobs')) job['id']: job['name'] as String,
    };
    return [
      heading('运行记录'),
      if (rows('reviews').isNotEmpty) ...[
        reviewQueue(rows('reviews')),
        const SizedBox(height: 14),
      ],
      Wrap(
        spacing: 8,
        runSpacing: 8,
        children: [
          for (final (value, label) in [
            ('all', '全部'),
            ('active', '队列与运行中'),
            ('attention', '待处理'),
            ('child_session', '子会话'),
          ])
            FilterChip(
              label: Text(label),
              selected: runFilter == value,
              onSelected: (_) => setState(() => runFilter = value),
            ),
        ],
      ),
      const SizedBox(height: 14),
      if (visible.isEmpty) const ListTile(title: Text('没有符合条件的运行记录')),
      for (final run in visible) ...[
        Card(
          child: ListTile(
            contentPadding: const EdgeInsets.symmetric(
              horizontal: 16,
              vertical: 5,
            ),
            leading: Icon(
              run['location'] == 'child_session'
                  ? Icons.desktop_windows_outlined
                  : Icons.memory_rounded,
              color: Theme.of(context).colorScheme.primary,
            ),
            title: Text(names[run['job']] ?? run['job'] as String),
            trailing: StatusPill(
              labels[run['state']] ?? run['state'] as String,
              good: run['state'] == 'done',
            ),
            subtitle: SelectableText(
              '${DateTime.fromMillisecondsSinceEpoch((run['updated_at'] as int) * 1000).toLocal().toString().split('.').first}'
              ' · 尝试 ${run['attempts']} 次'
              '${(run['preflight_waits'] as num? ?? 0) > 0 ? ' · 条件等待 ${run['preflight_waits']} 次' : ''}'
              '${run['state'] == 'waiting' && run['available_at'] is int ? '\n下次检查：${stamp(run['available_at'] as int)}' : ''}'
              '${['queued', 'checking', 'waiting'].contains(run['state']) && run['deadline'] is int ? ' · 截止：${stamp(run['deadline'] as int)}' : ''}'
              '${(run['detail'] as String).isEmpty ? '' : '\n${run['detail']}'}',
            ),
          ),
        ),
        const SizedBox(height: 9),
      ],
    ];
  }

  Widget projectList() {
    return FutureBuilder<List<Json>>(
      future: projects,
      builder: (context, state) {
        if (state.hasError) return const Text('无法读取项目目录');
        if (!state.hasData) return const LinearProgressIndicator();
        return CatalogPage(
          projects: state.data!,
          jobs: rows('jobs'),
          config: widget.config,
        );
      },
    );
  }

  Widget debugger(Json? status) {
    final known = error == null && snapshot.isNotEmpty;
    final enabled = known && status != null;
    final reachable = enabled && status['listening'] == true;
    final port = status?['port'];
    final title = !known
        ? '状态未知'
        : !enabled
        ? '可选功能未启用'
        : reachable
        ? '本机端口可达'
        : '本机端口未就绪';
    final detail = !known
        ? '尚未获取执行器状态。请检查配置和执行器路径，然后刷新。'
        : !enabled
        ? '默认关闭，不探测端口，也不影响自动化。仅需状态检查时，可在本地配置中启用 wmpf.enabled。'
        : reachable
        ? 'TCP 连接成功，仅说明本机有程序监听此端口，不代表已连接调试器。'
        : '未在此端口建立 TCP 连接。可核对本地配置的端口，其他任务不受影响。';
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        heading('WMPF 状态', '可选 · 仅检查本机回环端口，不启动、附加或控制调试器。'),
        Card(
          child: Padding(
            padding: const EdgeInsets.all(18),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    const Icon(Icons.sensors_outlined),
                    const SizedBox(width: 10),
                    Flexible(child: StatusPill(title, good: reachable)),
                  ],
                ),
                const SizedBox(height: 12),
                Text(detail),
                if (enabled && port != null)
                  Padding(
                    padding: const EdgeInsets.only(top: 10),
                    child: SelectableText('127.0.0.1:$port'),
                  ),
              ],
            ),
          ),
        ),
      ],
    );
  }
}

class StatusPill extends StatelessWidget {
  const StatusPill(this.label, {super.key, required this.good});
  final String label;
  final bool good;
  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final ink = good ? colors.onTertiaryContainer : colors.onSurfaceVariant;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: good ? colors.tertiaryContainer : colors.surfaceContainerHighest,
        borderRadius: BorderRadius.circular(20),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (good) ...[
              Icon(Icons.circle, size: 7, color: ink),
              const SizedBox(width: 5),
            ],
            Text(
              label,
              style: Theme.of(context).textTheme.labelSmall
                  ?.copyWith(color: ink, fontWeight: FontWeight.w600),
            ),
          ],
        ),
      ),
    );
  }
}
