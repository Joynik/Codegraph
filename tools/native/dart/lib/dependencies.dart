import 'dart:io';
import 'dart:isolate';

import 'package:analyzer/src/dart/analysis/analysis_context_collection.dart';
import 'package:analyzer/src/dart/analysis/file_state.dart' show FileState;

// Only send paths to helper isolates. Driver objects and source buffers stay
// on the analyzer isolate. Missing paths also matter when a file reappears.
List<String> _probe(List<String> paths, int since) {
  final candidates = <String>[];
  for (final path in paths) {
    final stat = FileStat.statSync(path);
    if (stat.type != FileSystemEntityType.file ||
        stat.modified.millisecondsSinceEpoch >= since ||
        stat.changed.millisecondsSinceEpoch >= since) {
      candidates.add(path);
    }
  }
  return candidates;
}

Future<List<String>> _background(List<String> paths, int since) async {
  try {
    return await Isolate.run(() => _probe(paths, since));
  } on IsolateSpawnException {
    return _probe(paths, since);
  }
}

// Check every imported file on every refresh. A directory timestamp alone
// cannot detect an in-place edit, and filesystem notifications can arrive late.
Future<List<String>> changedDependencies(
  AnalysisContextCollectionImpl contexts,
  Map<String, int> selected,
  String sdk,
  DateTime lastPass,
) async {
  final prefix = '$sdk${Platform.pathSeparator}';
  final loaded = <String, FileState>{};
  for (final context in contexts.contexts) {
    for (final file in context.driver.knownFiles) {
      final path = file.path;
      if (file.uri.scheme != 'dart' &&
          !path.startsWith(prefix) &&
          path.endsWith('.dart') &&
          !selected.containsKey(path)) {
        loaded.putIfAbsent(path, () => file);
      }
    }
  }
  final changes = <String>[];
  final paths = <String>[];
  for (final file in loaded.values) {
    if (file.exists) {
      paths.add(file.path);
    } else if (File(file.path).existsSync()) {
      changes.add(file.path);
    }
  }
  final since = lastPass.millisecondsSinceEpoch;
  final pending = <Future<List<String>>>[];
  if (paths.length >= 1024) {
    final size = paths.length ~/ 3;
    pending.add(_background(paths.sublist(0, size), since));
    pending.add(_background(paths.sublist(size, size * 2), since));
    paths.removeRange(0, size * 2);
  }
  final candidates = _probe(paths, since);
  for (final batch in await Future.wait(pending)) {
    candidates.addAll(batch);
  }
  for (final path in candidates) {
    final file = File(path);
    if (!file.existsSync() ||
        file.readAsStringSync() != loaded[path]!.content) {
      changes.add(path);
    }
  }
  return changes;
}
