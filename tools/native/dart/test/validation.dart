// Compare the live worker with a fresh analyzer after edits outside the selection.
import 'dart:convert';
import 'dart:io';

import '../bin/codegraph_native_dart.dart' as worker;

Future<void> main() async {
  final tmp = Directory.systemTemp.createTempSync('dart-validation-');
  final root = tmp.resolveSymbolicLinksSync();
  final sdk = File(Platform.resolvedExecutable).parent.parent.path;
  final live = worker.Workspace(root, sdk);
  try {
    final package = Directory('$root/pkg/lib')..createSync(recursive: true);
    final config = Directory('$root/.dart_tool')..createSync();
    File('${config.path}/package_config.json').writeAsStringSync(
      jsonEncode({
        'configVersion': 2,
        'packages': [
          {
            'name': 'pkg',
            'languageVersion': '3.13',
            'rootUri': '../pkg/',
            'packageUri': 'lib/',
          },
        ],
      }),
    );
    File('$root/caller.dart').writeAsStringSync("""
import 'bridge.dart';
extension First on A { void run() {} }
extension Second on B { void run() {} }
void main() { make().run(); }
""");
    final bridge = File('$root/bridge.dart');
    const export = "export 'package:pkg/api.dart';";
    bridge.writeAsStringSync(export);
    // Keep this dependency above the parallel probe threshold even when
    // the implementation file disappears.
    final library = StringBuffer("part 'impl.dart';");
    for (var i = 0; i < 1024; i++) {
      library.writeln("part 'unit$i.dart';");
      File('${package.path}/unit$i.dart')
          .writeAsStringSync("part of 'api.dart';");
    }
    library.writeln('class A {} class B {}');
    File('${package.path}/api.dart').writeAsStringSync(library.toString());
    final impl = File('${package.path}/impl.dart');
    const a = "part of 'api.dart'; A make() => A();";
    const b = "part of 'api.dart'; B make() => B();";
    const files = ['caller.dart'];
    var revision = 0;
    Future<void> verify(int? line) async {
      final reply = await live.analyze(files, ++revision);
      final dynamic graph = (reply['workspaces'] as List).single;
      final cold = worker.Workspace(root, sdk);
      try {
        final fresh = await cold.analyze(files, null);
        final dynamic reference = (fresh['workspaces'] as List).single;
        if (revision > 1 &&
            (reply['base'] != revision - 1 ||
                (reply['replace'] as List).single != 0)) {
          throw StateError('expected an incremental replacement at $revision');
        }
        for (final key in [
          'sites',
          'partial_files',
          'definitions',
          'callbacks',
          'deferred',
        ]) {
          if (jsonEncode(graph[key]) != jsonEncode(reference[key])) {
            throw StateError('stale $key at $revision');
          }
        }
        if (line == null
            ? graph['sites'].isNotEmpty || graph['partial_files'].isEmpty
            : graph['sites'].single[2][1] != line ||
                  graph['partial_files'].isNotEmpty) {
          throw StateError('wrong target at $revision');
        }
      } finally {
        await cold.dispose();
      }
    }

    impl.writeAsStringSync(a);
    await verify(2);
    await live.trim();
    impl.writeAsStringSync(b);
    await verify(3);
    final replacement = File('$root/replacement')..writeAsStringSync(a);
    replacement.setLastModifiedSync(DateTime.fromMillisecondsSinceEpoch(1000));
    replacement.renameSync(impl.path);
    await verify(2);
    impl.deleteSync();
    await verify(null);
    impl.writeAsStringSync(b);
    await verify(3);
    bridge.writeAsStringSync("""
import 'package:pkg/api.dart';
export 'package:pkg/api.dart' hide make;
A make() => A();
""");
    await verify(2);
    bridge.writeAsStringSync(export);
    await verify(3);
  } finally {
    await live.dispose();
    tmp.deleteSync(recursive: true);
  }
}
