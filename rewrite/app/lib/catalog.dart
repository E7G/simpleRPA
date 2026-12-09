import 'dart:convert';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

typedef CatalogRow = Map<String, dynamic>;

/// Produces only a user-reviewed JSON draft, never a download, config write or
/// command. The worker already supports both action shapes. Use a list for argv
/// so spaces, backslashes and shell metacharacters remain literal arguments.
Map<String, Object?> draftJob({
  required CatalogRow? project,
  required String id,
  required String name,
  required String path,
  required String arguments,
  String workingDirectory = '',
  Set<String> usedIds = const {},
}) {
  final key = id.trim();
  final label = name.trim();
  final localPath = path.trim();
  final cwd = workingDirectory.trim();
  final preset = project?['program'] is String;
  if (!RegExp(r'^[a-zA-Z0-9_-]+$').hasMatch(key)) {
    throw const FormatException('任务 ID 只能含字母、数字、短横线和下划线。');
  }
  if (usedIds.contains(key)) throw const FormatException('任务 ID 已存在，请换一个。');
  if (label.isEmpty) throw const FormatException('请填写任务名称。');
  // This draft targets the Windows child session. Network paths, shell
  // fragments and relative paths are not substitutes for a local install.
  bool local(String s) =>
      RegExp(r'^[a-zA-Z]:[\\/]').hasMatch(s) &&
      !RegExp(r'[<>:"|?*\x00-\x1f]').hasMatch(s.substring(2));
  if (!local(localPath) ||
      (!preset && !localPath.toLowerCase().endsWith('.exe'))) {
    throw FormatException(
      preset ? '请填写本地安装目录，例如 C:/Apps/BetterGI。' : '请填写可信本地可执行文件的完整 .exe 路径。',
    );
  }
  if (cwd.isNotEmpty && !local(cwd)) {
    throw const FormatException('工作目录须为本地绝对路径。');
  }
  List<String> args = [];
  if (!preset && arguments.trim().isNotEmpty) {
    dynamic raw;
    try {
      raw = jsonDecode(arguments);
    } on FormatException {
      throw const FormatException('参数须为 JSON 字符串数组，例如 ["--daily", "账号 A"]。');
    }
    if (raw is! List || raw.any((v) => v is! String || v.contains('\u0000'))) {
      throw const FormatException('每个参数须为不含空字符的独立字符串。');
    }
    args = raw.cast<String>();
  }
  return {
    'id': key,
    'name': label,
    'location': 'child_session',
    'schedule': null,
    'action': preset
        ? {'kind': 'catalog', 'project': project!['id'], 'install': localPath}
        : {
            'kind': 'project',
            'command': {
              'program': localPath,
              'args': args,
              if (cwd.isNotEmpty) 'cwd': cwd,
            },
            'retry_safe': false,
          },
  };
}

class CatalogPage extends StatefulWidget {
  const CatalogPage({
    super.key,
    required this.projects,
    required this.jobs,
    required this.config,
  });
  final List<CatalogRow> projects;
  final List<CatalogRow> jobs;
  final String config;
  @override
  State<CatalogPage> createState() => _CatalogPageState();
}

class _CatalogPageState extends State<CatalogPage> {
  String query = '';
  String filter = 'all';
  final search = TextEditingController();

  @override
  void dispose() {
    search.dispose();
    super.dispose();
  }

  Future<void> setup(CatalogRow? project) => showDialog<void>(
    context: context,
    builder: (_) => AdapterDraftDialog(
      project: project,
      projects: widget.projects,
      jobs: widget.jobs,
      config: widget.config,
    ),
  );

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final c = theme.colorScheme;
    final term = query.toLowerCase().trim();
    final total = widget.projects.length;
    final presets = widget.projects.where((p) => p['program'] is String).length;
    final results = widget.projects.where((p) {
      final preset = p['program'] is String;
      return (filter == 'all' || (filter == 'preset' ? preset : !preset)) &&
          ('${p['game']} ${p['id']}'.toLowerCase().contains(term));
    }).toList();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          '项目目录',
          style: theme.textTheme.headlineSmall?.copyWith(
            fontWeight: FontWeight.w700,
          ),
        ),
        const SizedBox(height: 6),
        Text(
          '收录 $total 个上游项目，其中 $presets 个有启动预设。目录不代表已安装，不会自动下载或运行软件。',
          style: TextStyle(color: c.onSurfaceVariant),
        ),
        const SizedBox(height: 16),
        Wrap(
          spacing: 10,
          runSpacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            FilledButton.tonalIcon(
              key: const ValueKey('custom-adapter'),
              onPressed: () => setup(null),
              icon: const Icon(Icons.add_rounded),
              label: const Text('自定义脚本'),
            ),
            Text(
              '来源：OK 脚本管家 · 启动配置可预览',
              style: theme.textTheme.bodySmall?.copyWith(
                color: c.onSurfaceVariant,
              ),
            ),
          ],
        ),
        const SizedBox(height: 16),
        TextField(
          key: const ValueKey('catalog-search'),
          controller: search,
          onChanged: (text) => setState(() => query = text),
          decoration: InputDecoration(
            prefixIcon: const Icon(Icons.search),
            hintText: '搜索游戏名称或项目 ID',
            suffixIcon: query.isEmpty
                ? null
                : IconButton(
                    tooltip: '清空搜索',
                    icon: const Icon(Icons.close),
                    onPressed: () {
                      search.clear();
                      setState(() => query = '');
                    },
                  ),
          ),
        ),
        const SizedBox(height: 10),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            for (final (value, label) in [
              ('all', '全部 $total'),
              ('preset', '启动预设 $presets'),
              ('custom', '自配适配器 ${total - presets}'),
            ])
              ChoiceChip(
                key: ValueKey('catalog-filter-$value'),
                label: Text(label),
                selected: value == filter,
                onSelected: (_) => setState(() => filter = value),
              ),
          ],
        ),
        const SizedBox(height: 16),
        if (results.isEmpty)
          Card(
            child: Padding(
              padding: const EdgeInsets.all(20),
              child: Text(
                '没有匹配的项目。可更换关键词或选择「全部」。',
                style: TextStyle(color: c.onSurfaceVariant),
              ),
            ),
          ),
        for (final p in results)
          Padding(
            padding: const EdgeInsets.only(bottom: 8),
            child: Card(
              key: ValueKey('catalog-project-${p['id']}'),
              child: Padding(
                padding: const EdgeInsets.all(14),
                child: Row(
                  children: [
                    DecoratedBox(
                      decoration: BoxDecoration(
                        color: p['program'] == null
                            ? c.surfaceContainerHighest
                            : c.secondaryContainer,
                        borderRadius: BorderRadius.circular(10),
                      ),
                      child: Padding(
                        padding: const EdgeInsets.all(10),
                        child: Icon(
                          p['program'] == null
                              ? Icons.extension_outlined
                              : Icons.view_module_outlined,
                          size: 21,
                          color: c.primary,
                        ),
                      ),
                    ),
                    const SizedBox(width: 12),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            p['game'] as String,
                            style: theme.textTheme.titleSmall?.copyWith(
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                          Text(
                            '${p['id']} · ${p['program'] == null ? '需自配适配器' : '可用启动预设'}',
                            style: theme.textTheme.bodySmall?.copyWith(
                              color: c.onSurfaceVariant,
                            ),
                          ),
                          if (widget.jobs.any(
                            (j) => j['catalog_project'] == p['id'],
                          ))
                            Text(
                              '已关联任务：${widget.jobs.where((j) => j['catalog_project'] == p['id']).map((j) => j['name']).join('、')}',
                              style: theme.textTheme.labelSmall?.copyWith(
                                color: c.primary,
                              ),
                            ),
                        ],
                      ),
                    ),
                    IconButton(
                      icon: const Icon(Icons.link),
                      tooltip: '复制上游仓库地址',
                      onPressed: () async {
                        await Clipboard.setData(
                          ClipboardData(text: p['url'] as String),
                        );
                        if (context.mounted)
                          ScaffoldMessenger.of(context).showSnackBar(
                            const SnackBar(content: Text('已复制上游仓库地址')),
                          );
                      },
                    ),
                    IconButton.filledTonal(
                      key: ValueKey('catalog-setup-${p['id']}'),
                      icon: const Icon(Icons.tune),
                      tooltip: '生成任务配置',
                      onPressed: () => setup(p),
                    ),
                  ],
                ),
              ),
            ),
          ),
      ],
    );
  }
}

class AdapterDraftDialog extends StatefulWidget {
  const AdapterDraftDialog({
    super.key,
    required this.project,
    required this.projects,
    required this.jobs,
    required this.config,
  });
  final CatalogRow? project;
  final List<CatalogRow> projects;
  final List<CatalogRow> jobs;
  final String config;
  @override
  State<AdapterDraftDialog> createState() => _AdapterDraftDialogState();
}

class _AdapterDraftDialogState extends State<AdapterDraftDialog> {
  late final TextEditingController id, name;
  final path = TextEditingController();
  final args = TextEditingController(text: '[]');
  final cwd = TextEditingController();
  String? issue;
  String? result;
  bool get preset => widget.project?['program'] is String;
  Set<String> get ids => widget.jobs.map((j) => j['id'] as String).toSet();

  @override
  void initState() {
    super.initState();
    final p = widget.project;
    final base = p == null
        ? 'custom-job'
        : 'catalog-${widget.projects.indexOf(p) + 1}';
    var key = base, n = 1;
    while (ids.contains(key)) {
      key = '$base-${++n}';
    }
    id = TextEditingController(text: key);
    name = TextEditingController(
      text: p == null ? '自定义任务' : "${p['game']} · ${p['id']}",
    );
  }

  @override
  void dispose() {
    for (final field in [id, name, path, args, cwd]) {
      field.dispose();
    }
    super.dispose();
  }

  void generate() {
    try {
      final value = draftJob(
        project: widget.project,
        id: id.text,
        name: name.text,
        path: path.text,
        arguments: args.text,
        workingDirectory: cwd.text,
        usedIds: ids,
      );
      setState(() {
        result = const JsonEncoder.withIndent('  ').convert(value);
        issue = null;
      });
    } on FormatException catch (error) {
      setState(() => issue = error.message.toString());
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final p = widget.project;
    Widget field(
      String key,
      String label,
      TextEditingController controller, {
      String? hint,
    }) => Padding(
      padding: const EdgeInsets.only(top: 12),
      child: TextField(
        key: ValueKey('draft-$key'),
        controller: controller,
        decoration: InputDecoration(labelText: label, hintText: hint),
        autocorrect: false,
      ),
    );
    return AlertDialog(
      title: Text(
        result == null ? (p == null ? '自定义脚本' : '配置 ${p['id']}') : '任务配置草稿',
      ),
      content: SizedBox(
        width: 500,
        child: SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              if (result == null) ...[
                const Text('仅生成草稿。先在目标机安装可信程序，再填写路径；新任务默认使用 Windows 子会话，定时关闭。'),
                if (preset)
                  Padding(
                    padding: const EdgeInsets.only(top: 10),
                    child: SelectableText(
                      '预设程序：${p!['program']}\n参数（逐项）：${jsonEncode(p['args'] ?? [])}',
                      style: theme.textTheme.bodySmall,
                    ),
                  ),
                field('id', '唯一任务 ID', id),
                field('name', '任务名称', name),
                field(
                  'path',
                  preset ? '本地安装目录' : '本地适配器 .exe 路径',
                  path,
                  hint: preset ? 'C:/Apps/BetterGI' : 'C:/Tools/adapter.exe',
                ),
                if (!preset) ...[
                  field('args', '参数（JSON 字符串数组）', args),
                  field('cwd', '工作目录（可选）', cwd),
                ],
                if (issue != null)
                  Padding(
                    padding: const EdgeInsets.only(top: 12),
                    child: Text(
                      issue!,
                      style: TextStyle(color: theme.colorScheme.error),
                    ),
                  ),
              ] else ...[
                Text(
                  '将此对象添加到 ${widget.config.isEmpty ? 'config/local.json' : widget.config} 的 jobs 数组中，不要覆盖已有任务。重启相应执行器，再到「任务」里检查配置。',
                ),
                const SizedBox(height: 12),
                Container(
                  width: double.infinity,
                  padding: const EdgeInsets.all(12),
                  decoration: BoxDecoration(
                    color: theme.colorScheme.surfaceContainerHigh,
                    borderRadius: BorderRadius.circular(10),
                  ),
                  child: SelectableText(
                    result!,
                    key: const ValueKey('draft-json'),
                    style: theme.textTheme.bodySmall?.copyWith(
                      fontFamily: 'monospace',
                    ),
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('关闭'),
        ),
        if (result != null)
          TextButton(
            onPressed: () => setState(() => result = null),
            child: const Text('返回编辑'),
          ),
        FilledButton(
          onPressed: result == null
              ? generate
              : () async {
                  await Clipboard.setData(ClipboardData(text: result!));
                  if (context.mounted) {
                    final messenger = ScaffoldMessenger.of(context);
                    Navigator.pop(context);
                    messenger.showSnackBar(
                      const SnackBar(content: Text('已复制草稿，尚未写入配置或运行任务')),
                    );
                  }
                },
          child: Text(result == null ? '预览配置' : '复制 JSON'),
        ),
      ],
    );
  }
}
