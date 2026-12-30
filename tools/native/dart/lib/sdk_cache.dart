import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:analyzer/dart/analysis/results.dart';
import 'package:analyzer/src/dart/analysis/analysis_context_collection.dart';
import 'package:analyzer/src/dart/analysis/byte_store.dart';
import 'package:path/path.dart' as p;

import 'summaries.dart';

// Only explicit preparation writes shared data. Ordinary analysis always
// sends new summaries to the project store, including application libraries.
class ProjectStore implements ByteStore {
  final ByteStore project;
  final SummaryStore sdk;
  ProjectStore(this.project, this.sdk);

  @override
  Uint8List? get(String key) => project.get(key) ?? sdk.get(key);

  @override
  Uint8List putGet(String key, Uint8List bytes) => project.putGet(key, bytes);

  @override
  void release(Iterable<String> keys) => project.release(keys);
}

SummaryStore? sdkStore(String sdk, {bool create = false}) {
  final home = Platform.environment['HOME'];
  final path =
      Platform.environment['CODEGRAPH_DART_SDK_CACHE'] ??
      (home == null ? null : p.join(home, '.cache', 'codegraph', 'dart-sdk'));
  if (path == null || !p.isAbsolute(path)) return null;
  try {
    final dir = Directory(path);
    if (create && !dir.existsSync()) {
      dir.parent.createSync(recursive: true);
      if (dir.parent.resolveSymbolicLinksSync() != dir.parent.path) return null;
      // createTemp produces an owner-only directory, regardless of umask.
      final tmp = dir.parent.createTempSync('.prepare-');
      try {
        if (!dir.existsSync()) tmp.renameSync(path);
      } finally {
        if (tmp.existsSync()) tmp.deleteSync();
      }
    }
    if (!dir.existsSync()) return null;
    final executable = File(Platform.resolvedExecutable).statSync();
    final version = File(p.join(sdk, 'version')).readAsStringSync();
    // Stable namespace across launches. The analyzer independently checks
    // each library's transitive API signature via its linked key.
    final stamp = [
      Directory(sdk).resolveSymbolicLinksSync(),
      version,
      executable.size,
      executable.modified.microsecondsSinceEpoch,
    ].join('|');
    var hash = 0xcbf29ce484222325;
    for (final byte in utf8.encode(stamp)) {
      hash = (hash ^ byte) * 0x100000001b3;
    }
    final id = hash.toRadixString(16).replaceFirst('-', '').padLeft(16, '0');
    return SummaryStore.open(path, id, cleanTemporary: create);
  } on FileSystemException {
    return null;
  }
}

// Resolve only a synthetic entry point in a trusted Flutter package's
// dependency environment. Never walk its application or test source tree.
Future<int> prepareSdk(String sdk, String root) async {
  final config = File(p.join(root, '.dart_tool', 'package_config.json'));
  final packages =
      (jsonDecode(config.readAsStringSync()) as Map)['packages'] as List;
  final names = packages.map((e) => e['name']).toSet();
  if (!names.contains('flutter')) throw const FormatException();
  final store = sdkStore(sdk, create: true);
  if (store == null) throw StateError('No private SDK cache');
  final tmp = Directory.systemTemp.createTempSync('codegraph-sdk-');
  try {
    final entry = File(p.join(tmp.resolveSymbolicLinksSync(), 'sdk.dart'));
    entry.writeAsStringSync(
      [
        "import 'package:flutter/material.dart';",
        "import 'package:flutter/cupertino.dart';",
        // Some Flutter releases distribute the UI libraries separately.
        // The package map is authoritative for optional dependencies.
        for (final name in const [
          'material_ui',
          'cupertino_ui',
          'flutter_localizations',
          'flutter_test',
          'flutter_web_plugins',
          'vector_math',
        ])
          if (names.contains(name)) "import 'package:$name/$name.dart';",
      ].join('\n'),
    );
    final bytes = MemoryByteStore();
    final contexts = AnalysisContextCollectionImpl(
      // The analyzer includes the literal SDK path in summary keys.
      // Match the canonical path supplied by the watch host.
      sdkPath: Directory(sdk).resolveSymbolicLinksSync(),
      includedPaths: [entry.path],
      packageConfigFile: config.path,
      byteStore: bytes,
    );
    try {
      final result = await contexts
          .contextFor(entry.path)
          .currentSession
          .getResolvedUnit(entry.path);
      if (result is! ResolvedUnitResult ||
          result.diagnostics.any((d) => d.severity.name == 'error')) {
        throw StateError('Cannot resolve Flutter imports');
      }
      var stored = 0;
      for (final item in bytes.map.entries) {
        if (!item.key.endsWith('.linked') || item.value.length < 4096) continue;
        store.putGet(item.key, item.value);
        if (store.get(item.key) != null) stored++;
      }
      if (stored == 0) throw StateError('No summaries saved');
      return stored;
    } finally {
      await contexts.dispose();
    }
  } finally {
    tmp.deleteSync(recursive: true);
  }
}
