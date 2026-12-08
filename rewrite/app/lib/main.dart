import 'dart:async';
import 'dart:convert';
import 'dart:io';

// Use SDK Material for compatibility with earlier desktop Flutter releases.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

typedef Json = Map<String, dynamic>;

void main(List<String> arguments) {
  final executable = Platform.isWindows ? 'simplerpa.exe' : 'simplerpa';
  final engine = arguments.isNotEmpty
      ? arguments[0]
      : Platform.environment['SIMPLERPA_ENGINE'] ?? executable;
  final config = arguments.length > 1
      ? arguments[1]
      : Platform.environment['SIMPLERPA_CONFIG'] ?? 'config/local.json';
  runApp(RpaApp(engine: engine, config: config));
}

class RpaApp extends StatelessWidget {
  const RpaApp({super.key, required this.engine, required this.config});
  final String engine;
  final String config;

  @override
  Widget build(BuildContext context) {
    final theme = ThemeData(
      colorScheme: ColorScheme.fromSeed(
        seedColor: const Color(0xFF12685D),
        brightness: Brightness.light,
      ),
      useMaterial3: true,
    );
    return MaterialApp(
      title: 'simpleRPA',
      debugShowCheckedModeBanner: false,
      theme: theme,
      home: Dashboard(engine: engine, config: config),
    );
  }
}

class Dashboard extends StatefulWidget {
  const Dashboard({super.key, required this.engine, required this.config});
  final String engine;
  final String config;

  @override
  State<Dashboard> createState() => _DashboardState();
}

class _DashboardState extends State<Dashboard> {
  Json snapshot = {};
  String? error;
  bool refreshing = false;
  bool mutating = false;
  int page = 0;
  Timer? timer;
  late final Future<List<Json>> projects;

  @override
  void initState() {
    super.initState();
    projects = rootBundle.loadString('assets/projects.json').then((source) {
      return (jsonDecode(source) as List).map((row) => row as Json).toList();
    });
    refresh();
    timer = Timer.periodic(const Duration(seconds: 5), (_) => refresh());
  }

  @override
  void dispose() {
    timer?.cancel();
    super.dispose();
  }

  Future<String> command(List<String> arguments) async {
    final result = await Process.run(
      widget.engine,
      ['--config', widget.config, ...arguments],
      stdoutEncoding: utf8,
      stderrEncoding: utf8,
    ).timeout(const Duration(seconds: 20));
    if (result.exitCode != 0) {
      final detail = (result.stderr as String).trim();
      throw StateError(
        detail.isEmpty ? 'Rust 执行器退出（${result.exitCode}）' : detail,
      );
    }
    return result.stdout as String;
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

  @override
  Widget build(BuildContext context) {
    final wmpf = snapshot['wmpf'] as Json?;
    final sections = ['任务', '运行记录', '项目目录', if (wmpf != null) 'WMPF'];
    final icons = [
      Icons.playlist_play_rounded,
      Icons.history_rounded,
      Icons.apps_rounded,
      Icons.developer_mode_rounded,
    ];
    final selected = page.clamp(0, sections.length - 1);
    final colors = Theme.of(context).colorScheme;
    final width = MediaQuery.sizeOf(context).width;
    return Scaffold(
      appBar: AppBar(
        backgroundColor: colors.surface,
        title: const Text('simpleRPA'),
        actions: [
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8),
            child: Chip(
              avatar: Icon(
                workerActive
                    ? Icons.cloud_done_outlined
                    : Icons.cloud_off_outlined,
                size: 18,
              ),
              label: Text(workerActive ? '执行器在线' : '执行器未更新'),
            ),
          ),
          IconButton(
            onPressed: refresh,
            icon: const Icon(Icons.refresh),
            tooltip: '刷新',
          ),
          const SizedBox(width: 12),
        ],
      ),
      bottomNavigationBar: width < 720
          ? NavigationBar(
              selectedIndex: selected,
              onDestinationSelected: (value) => setState(() => page = value),
              destinations: [
                for (var i = 0; i < sections.length; i++)
                  NavigationDestination(
                    icon: Icon(icons[i]),
                    label: sections[i],
                  ),
              ],
            )
          : null,
      body: Row(
        children: [
          if (width >= 720)
            NavigationRail(
              extended: width >= 1040,
              labelType: width >= 1040
                  ? NavigationRailLabelType.none
                  : NavigationRailLabelType.all,
              selectedIndex: selected,
              onDestinationSelected: (value) => setState(() => page = value),
              destinations: [
                for (var i = 0; i < sections.length; i++)
                  NavigationRailDestination(
                    icon: Icon(icons[i]),
                    label: Text(sections[i]),
                  ),
              ],
            ),
          Expanded(
            child: ColoredBox(
              color: colors.surfaceContainerLowest,
              child: ListView(
                padding: const EdgeInsets.all(24),
                children: [
                  Text(
                    sections[selected],
                    style: Theme.of(context).textTheme.headlineMedium,
                  ),
                  const SizedBox(height: 16),
                  if (error case final detail?)
                    Card(
                      color: colors.errorContainer,
                      child: ListTile(
                        title: const Text('无法读取执行器状态'),
                        subtitle: SelectableText(detail),
                      ),
                    ),
                  if (selected == 0) ...jobs(),
                  if (selected == 1) ...runs(),
                  if (selected == 2) projectList(),
                  if (selected == 3 && wmpf != null) debugger(wmpf),
                ],
              ),
            ),
          ),
        ],
      ),
    );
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

  List<Widget> jobs() {
    final jobs = rows('jobs');
    return [
      if (jobs.isEmpty && error == null)
        const ListTile(title: Text('暂无任务'), subtitle: Text('请在执行器配置中添加任务。')),
      for (final job in jobs)
        Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  job['name'] as String,
                  style: Theme.of(context).textTheme.titleLarge,
                ),
                const SizedBox(height: 4),
                Text(describeSchedule(job['schedule'] as Json?)),
                if (job['isolated'] == true) const Text('需要独立运行机'),
                const SizedBox(height: 12),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    FilledButton.tonalIcon(
                      onPressed: mutating
                          ? null
                          : () => change([
                              'enqueue',
                              job['id'] as String,
                            ], '已加入队列'),
                      icon: const Icon(Icons.play_arrow_rounded),
                      label: const Text('立即排队'),
                    ),
                    OutlinedButton(
                      onPressed: mutating ? null : () => editSchedule(job),
                      child: const Text('定时'),
                    ),
                    TextButton(
                      onPressed: mutating
                          ? null
                          : () => change([
                              'verify',
                              job['id'] as String,
                            ], '静态检查通过'),
                      child: const Text('检查配置'),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
    ];
  }

  String describeSchedule(Json? schedule) {
    if (schedule == null) return '定时已关闭';
    return '每天 ${(schedule['time'] as String).substring(0, 5)} · ${schedule['timezone']}';
  }

  Future<void> editSchedule(Json job) async {
    final schedule = job['schedule'] as Json?;
    final time = TextEditingController(
      text: (schedule?['time'] as String?)?.substring(0, 5) ?? '07:00',
    );
    final zone = TextEditingController(
      text: schedule?['timezone'] as String? ?? '',
    );
    final selection = await showDialog<List<String>>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('每天定时'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              controller: time,
              decoration: const InputDecoration(labelText: '时间（HH:MM）'),
            ),
            TextField(
              controller: zone,
              decoration: const InputDecoration(
                labelText: 'IANA 时区，如 Asia/Shanghai',
              ),
            ),
          ],
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, ['--off']),
            child: const Text('关闭定时'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, [
              '--time',
              time.text.trim(),
              '--timezone',
              zone.text.trim(),
            ]),
            child: const Text('保存'),
          ),
        ],
      ),
    );
    // The dialog releases its fields after the transition.
    unawaited(
      Future<void>.delayed(const Duration(milliseconds: 350), () {
        time.dispose();
        zone.dispose();
      }),
    );
    if (selection != null && mounted) {
      await change(['schedule', job['id'] as String, ...selection], '定时已更新');
    }
  }

  List<Widget> runs() {
    const labels = {
      'queued': '排队中',
      'waiting': '等待重试',
      'running': '执行中',
      'done': '完成',
      'submitted': '已发送，待验证',
      'failed': '失败',
      'review': '需要确认',
      'expired': '已过期',
    };
    return [
      if (rows('runs').isEmpty) const ListTile(title: Text('暂无运行记录')),
      for (final run in rows('runs'))
        Card(
          child: ListTile(
            title: Text(
              '${run['job']} · ${labels[run['state']] ?? run['state']}',
            ),
            subtitle: SelectableText(
              '${DateTime.fromMillisecondsSinceEpoch((run['updated_at'] as int) * 1000).toLocal().toString().split('.').first}'
              ' · 检查或执行 ${run['attempts']} 次'
              '${(run['detail'] as String).isEmpty ? '' : '\n${run['detail']}'}',
            ),
          ),
        ),
    ];
  }

  Widget projectList() {
    return FutureBuilder<List<Json>>(
      future: projects,
      builder: (context, state) {
        if (state.hasError) return const Text('无法读取项目目录');
        if (!state.hasData) return const LinearProgressIndicator();
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            const Padding(
              padding: EdgeInsets.only(bottom: 12),
              child: Text('项目需要在独立运行机上安装并配置启动适配器。'),
            ),
            for (final row in state.data!)
              Card(
                child: ListTile(
                  leading: const Icon(Icons.videogame_asset_outlined),
                  title: Text(row['game'] as String),
                  subtitle: Text(
                    "${row['id']} · ${row.containsKey('program') ? '有启动预设' : '自定义适配器'}",
                  ),
                  trailing: IconButton(
                    tooltip: '复制仓库地址',
                    icon: const Icon(Icons.link),
                    onPressed: () async {
                      await Clipboard.setData(
                        ClipboardData(text: row['url'] as String),
                      );
                      if (mounted) showNotice('已复制仓库地址');
                    },
                  ),
                ),
              ),
          ],
        );
      },
    );
  }

  Widget debugger(Json status) {
    final port = status['port'];
    return Card(
      child: ListTile(
        leading: const Icon(Icons.developer_mode),
        title: Text(status['listening'] == true ? '本机调试端口可达' : '本机调试端口未就绪'),
        subtitle: SelectableText('127.0.0.1:$port'),
      ),
    );
  }
}
