// ignore: deprecated_member_use
import 'package:flutter/material.dart';

/// Reusable daily schedule controls; worker owns time-zone validation and persistence.
Future<List<String>?> showDailySchedule(
  BuildContext context, {
  Map<String, dynamic>? current,
  bool canDisable = true,
}) => showDialog<List<String>>(
  context: context,
  builder: (_) =>
      _DailyScheduleDialog(current: current, canDisable: canDisable),
);

String scheduleSummary(Map<String, dynamic>? schedule) {
  if (schedule == null) return '定时已关闭';
  final time = schedule['time'];
  final zone = schedule['timezone'];
  if (time is! String || time.length < 5 || zone is! String) return '请检查定时配置';
  return '每天 ${time.substring(0, 5)} · $zone';
}

class _DailyScheduleDialog extends StatefulWidget {
  const _DailyScheduleDialog({required this.current, required this.canDisable});

  final Map<String, dynamic>? current;
  final bool canDisable;

  @override
  State<_DailyScheduleDialog> createState() => _DailyScheduleDialogState();
}

class _DailyScheduleDialogState extends State<_DailyScheduleDialog> {
  final form = GlobalKey<FormState>();
  late final TextEditingController time;
  late final TextEditingController zone;

  @override
  void initState() {
    super.initState();
    final previousTime = widget.current?['time'];
    time = TextEditingController(
      text: previousTime is String && previousTime.length >= 5
          ? previousTime.substring(0, 5)
          : '07:00',
    );
    zone = TextEditingController(text: widget.current?['timezone'] as String?);
  }

  @override
  void dispose() {
    time.dispose();
    zone.dispose();
    super.dispose();
  }

  void save() {
    if (!form.currentState!.validate()) return;
    Navigator.pop(context, [
      '--time',
      time.text.trim(),
      '--timezone',
      zone.text.trim(),
    ]);
  }

  @override
  Widget build(BuildContext context) => AlertDialog(
    title: const Text('每天定时'),
    content: SizedBox(
      width: 380,
      child: SingleChildScrollView(
        child: Form(
          key: form,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              const Text('只保存计划，不会立即排队。请保持对应执行器可用。'),
              const SizedBox(height: 16),
              TextFormField(
                key: const ValueKey('daily-time'),
                controller: time,
                decoration: const InputDecoration(
                  labelText: '时间（24 小时制 HH:MM）',
                ),
                validator: (v) =>
                    RegExp(r'^([01]\d|2[0-3]):[0-5]\d$')
                        .hasMatch(v?.trim() ?? '')
                    ? null
                    : '请输入有效的时间，如 07:00',
              ),
              const SizedBox(height: 12),
              TextFormField(
                key: const ValueKey('daily-timezone'),
                controller: zone,
                decoration: const InputDecoration(
                  labelText: 'IANA 时区（例如 Asia/Shanghai 或 UTC）',
                ),
                validator: (v) =>
                    RegExp(r'^(?:UTC|GMT|[A-Za-z_]+(?:/[A-Za-z_+0-9-]+)+)$')
                        .hasMatch(v?.trim() ?? '')
                    ? null
                    : '请填写时区，避免在错误的本地时间执行',
                onFieldSubmitted: (_) => save(),
              ),
              const SizedBox(height: 8),
              Wrap(
                spacing: 8,
                runSpacing: 4,
                children: [
                  for (final tz in ['Asia/Shanghai', 'UTC'])
                    ActionChip(
                      label: Text(tz),
                      onPressed: () => zone.text = tz,
                    ),
                ],
              ),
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
      if (widget.canDisable)
        TextButton(
          onPressed: () => Navigator.pop(context, ['--off']),
          child: const Text('关闭定时'),
        ),
      FilledButton(
        key: const ValueKey('daily-confirm'),
        onPressed: save,
        child: const Text('保存定时'),
      ),
    ],
  );
}
