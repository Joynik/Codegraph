// Exercise the analyzer's live driver and interrupted cache publication.
import 'dart:convert';
import 'dart:io';

import '../bin/codegraph_native_dart.dart' as worker;
import '../lib/summaries.dart';

Future<void> dependency(String base, String sdk) async {
  final root = '$base/app';
  final lib = Directory('$base/pkg/lib')..createSync(recursive: true);
  Directory('$root/.dart_tool').createSync(recursive: true);
  File('$root/.dart_tool/package_config.json').writeAsStringSync(
    jsonEncode({
      'configVersion': 2,
      'packages': [
        {
          'name': 'pkg',
          'languageVersion': '3.11',
          'rootUri': lib.parent.uri.toString(),
          'packageUri': 'lib/',
        },
      ],
    }),
  );
  final api = File('${lib.path}/api.dart');
  File('$root/main.dart').writeAsStringSync("""
import 'package:pkg/api.dart';
extension AX on A { void ping() {} }
extension BX on B { void ping() {} }
void main(){ make().ping(); }
""");
  final workspace = worker.Workspace(root, sdk);
  try {
    var rev = 0;
    for (final type in ['A', 'B', 'A']) {
      api.writeAsStringSync('class A{} class B{} $type make()=>$type();');
      final reply = await workspace.analyze(['main.dart'], ++rev);
      final dynamic graph = (reply['workspaces'] as List).single;
      if (graph['sites'].length != 1 ||
          graph['sites'].single[2][1] != (type == 'A' ? 2 : 3)) {
        throw StateError('stale extension after external package edit: $reply');
      }
    }
    final unchanged = await workspace.analyze(['main.dart'], ++rev);
    if ((unchanged['replace'] as List).isNotEmpty)
      throw StateError('unchanged package triggered a rebuild');
  } finally {
    await workspace.dispose();
  }
}

Future<void> closures(String root, String sdk) async {
  File('$root/main.dart').writeAsStringSync('''
int load()=>1;
final value=(()=>load())();
final later=()=> (()=>load())();
''');
  final workspace = worker.Workspace(root, sdk);
  try {
    final reply = await workspace.analyze(['main.dart'], 1);
    final dynamic graph = (reply['workspaces'] as List).single;
    if (graph['sites'].length != 2 ||
        graph['callbacks'].length != 1 ||
        graph['callbacks'].single[1] != 3 ||
        graph['deferred'].length != 1 ||
        graph['deferred'].single[1] != 3)
      throw StateError('incorrect immediate closure: $graph');
  } finally {
    await workspace.dispose();
  }
}

Future<void> interrupted(String root) async {
  const id = '1234567890abcdef';
  final prefix = '$root/v1-$id-$id.linked.tmp-';
  final stale = File('${prefix}123')..writeAsStringSync('partial');
  stale.setLastModifiedSync(DateTime.now().subtract(const Duration(days: 1)));
  final recent = File('${prefix}124')..writeAsStringSync('writing');
  final other = File('${prefix}notes')..writeAsStringSync('keep');
  final link = Link('${prefix}125')..createSync(other.path);
  if (SummaryStore.open(root, id, cleanTemporary: false) == null ||
      !stale.existsSync()) {
    throw StateError('read-only store modified the SDK cache');
  }
  // A lock in the current process cannot model a second worker on Unix.
  final active = File('${prefix}126');
  final writer = await Process.start('python3', [
    '-c',
    """
import fcntl, os, sys
with open(sys.argv[1], 'w') as stream:
    fcntl.lockf(stream, fcntl.LOCK_EX)
    os.utime(sys.argv[1], (1, 1))
    print('ready', flush=True)
    sys.stdin.read()
""",
    active.path,
  ]);
  try {
    final ready = await writer.stdout
        .transform(utf8.decoder)
        .transform(const LineSplitter())
        .first;
    if (ready != 'ready' ||
        SummaryStore.open(root, id) == null ||
        stale.existsSync() ||
        !active.existsSync() ||
        !recent.existsSync() ||
        !link.existsSync() ||
        other.readAsStringSync() != 'keep') {
      throw StateError('unsafe temporary cache cleanup');
    }
  } finally {
    await writer.stdin.close();
    await writer.exitCode;
  }
  if (SummaryStore.open(root, id) == null || active.existsSync()) {
    throw StateError('abandoned cache file survived lock release');
  }
}

Future<void> main() async {
  final tmp = Directory.systemTemp.createTempSync('dart-recovery-');
  final root = tmp.resolveSymbolicLinksSync();
  final sdk = File(Platform.resolvedExecutable).parent.parent.path;
  try {
    await interrupted(root);
    await dependency(root, sdk);
    await closures(root, sdk);
  } finally {
    tmp.deleteSync(recursive: true);
  }
}
