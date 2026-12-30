import 'dart:convert';
import 'dart:io';

import '../bin/codegraph_native_dart.dart' as worker;
import '../lib/sdk_cache.dart';
import '../lib/summaries.dart';

void check(bool ok, String message) {
  if (!ok) throw StateError(message);
}

Future<void> main(List<String> args) async {
  final tmp = Directory.systemTemp.createTempSync('dart-sdk-cache-');
  final root = tmp.resolveSymbolicLinksSync();
  final sdk = File(Platform.resolvedExecutable).parent.parent.path;
  final cache = '$root/prepared';
  // SDK launchers often provide a symlink. The Rust watcher resolves
  // this path before starting the worker.
  final alias = Link('$root/sdk-alias')..createSync(sdk);
  final env = {'DART_SDK': alias.path, 'CODEGRAPH_DART_SDK_CACHE': cache};
  Future<ProcessResult> prepare() =>
      Process.run(args.single, ['--prepare-sdk', root], environment: env);
  try {
    check(
      (await prepare()).exitCode != 0 && !Directory(cache).existsSync(),
      'accepted a missing package config',
    );
    Directory('$root/.dart_tool').createSync();
    Directory('$root/flutter/lib').createSync(recursive: true);
    File('$root/.dart_tool/package_config.json').writeAsStringSync(
      jsonEncode({
        'configVersion': 2,
        'packages': [
          {
            'name': 'flutter',
            'rootUri': '../flutter/',
            'packageUri': 'lib/',
            'languageVersion': '3.11',
          },
        ],
      }),
    );
    File('$root/flutter/lib/material.dart').writeAsStringSync(
      List.generate(350, (i) => 'class Widget$i {}').join('\n'),
    );
    File('$root/flutter/lib/cupertino.dart')
        .writeAsStringSync('class Button {}');
    final result = await prepare();
    check(
      result.exitCode == 0 && jsonDecode(result.stdout)['summaries'] > 0,
      'preparation failed: ${result.stderr}',
    );
    final directory = Directory(cache);
    final files = directory.listSync();
    check(
      files.isNotEmpty && directory.statSync().mode & 0x3f == 0,
      'missing private cache',
    );
    final canonical = '$root/canonical';
    final direct = await Process.run(
      args.single,
      ['--prepare-sdk', root],
      environment: {'DART_SDK': sdk, 'CODEGRAPH_DART_SDK_CACHE': canonical},
    );
    final names = Directory(canonical)
        .listSync()
        .map((f) => f.uri.pathSegments.last)
        .toSet();
    check(
      direct.exitCode == 0 &&
          names.length == files.length &&
          files.every((f) => names.contains(f.uri.pathSegments.last)),
      'SDK link and canonical path produced different summary keys',
    );
    final id = files.first.uri.pathSegments.last.split('-')[1];
    final shared = SummaryStore.open(cache, id)!;
    final local = SummaryStore.open(
      tmp.createTempSync('local-').resolveSymbolicLinksSync(),
      id,
    )!;
    final workspace = worker.Workspace(
      root,
      sdk,
      summaries: ProjectStore(local, shared),
    );
    try {
      final api = File('$root/api.dart')..writeAsStringSync('void f() {}');
      final main = File('$root/main.dart');
      const original =
          "import 'package:flutter/material.dart';\nimport 'api.dart';\nvoid main() { Widget1(); f(); }";
      main.writeAsStringSync(original);
      const selected = ['api.dart', 'main.dart'];
      await workspace.analyze(selected, 1);
      check(shared.hits > 0, 'did not reuse SDK summaries');
      main.writeAsStringSync('$original\n// comment');
      await workspace.analyze(selected, 2);
      await workspace.collection!.scheduler.waitForIdle();
      await workspace.trim();
      check(
        workspace
            .collection!
            .contexts
            .single
            .driver
            .libraryContext
            .loadedBundles
            .isNotEmpty,
        'no hot library after trim',
      );
      api.writeAsStringSync('\nvoid f() {}');
      final reply = await workspace.analyze(selected, 3);
      final dynamic ws = (reply['workspaces'] as List).single;
      check(
        reply['base'] == 2 && ws['sites'].single[2].join(',') == '0,2,6',
        'stale target after reloading libraries',
      );
      check(
        directory.listSync().length == files.length,
        'wrote to shared cache',
      );
    } finally {
      await workspace.dispose();
    }
  } finally {
    tmp.deleteSync(recursive: true);
  }
}
