// A compact session must resolve new calls into an unchanged dependency.
import 'dart:io';

import '../bin/codegraph_native_dart.dart' as worker;

Future<void> main() async {
  final tmp = Directory.systemTemp.createTempSync('dart-retention-');
  final root = tmp.resolveSymbolicLinksSync();
  final workspace = worker.Workspace(
    root,
    File(Platform.resolvedExecutable).parent.parent.path,
  );
  try {
    File('$root/api.dart').writeAsStringSync('void foo() {}');
    final main = File('$root/main.dart');
    const prefix = "import 'api.dart';\nvoid main()";
    for (var rev = 1; rev <= 3; rev++) {
      main.writeAsStringSync('$prefix { ${"foo(); " * rev}}');
      final reply = await workspace.analyze(['api.dart', 'main.dart'], rev);
      final dynamic ws = (reply['workspaces'] as List).single;
      if (ws['sites'].length != rev ||
          ws['sites'].any((s) => s[2].join(',') != '0,1,6')) {
        throw StateError('lost target in unchanged dependency');
      }
      final graph = workspace.previous!;
      if (graph.calls.isNotEmpty || graph.definitions.isNotEmpty) {
        throw StateError('retained previously sent graph records');
      }
    }
  } finally {
    await workspace.dispose();
    tmp.deleteSync(recursive: true);
  }
}
