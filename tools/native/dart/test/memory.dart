import 'dart:io';
import 'dart:typed_data';
import '../bin/codegraph_native_dart.dart' as worker;
import '../lib/summaries.dart';

void check(bool ok, String message) {
  if (!ok) throw StateError(message);
}

const id = '1234567890abcdef';

void storage(Directory dir) {
  const a = '0123456789abcdef0123456789abcdef.linked';
  const b = 'fedcba9876543210fedcba9876543210.linked';
  final data = Uint8List(4096)..[0] = 11;
  SummaryStore open() => SummaryStore.open(dir.path, id, budget: 5000)!;
  final store = open();
  store.putGet('../$a', data);
  store.putGet('0123456789abcdef.unlinked2', data);
  check(dir.listSync().isEmpty, 'unexpected cache entry');
  store.putGet(a, data);
  check(open().get(a)?.first == 11, 'lost persisted summary');
  check(
    SummaryStore.open(dir.path, '0000000000000000')!.get(a) == null,
    'identity mismatch',
  );
  final file = dir.listSync().single as File;
  final bad = file.readAsBytesSync();
  bad[120] ^= 1;
  file.writeAsBytesSync(bad);
  check(store.get(a) == null, 'accepted damaged summary');
  store.putGet(a, data);
  store.putGet(b, data);
  check(open().get(a) == null && open().get(b)?.first == 11, 'disk budget');
  final victim = File('${dir.parent.path}/victim')
    ..writeAsStringSync('unchanged');
  final leaf = dir.listSync().single;
  leaf.deleteSync();
  Link(leaf.path).createSync(victim.path);
  check(store.get(b) == null, 'followed a symlink');
  store.putGet(b, data);
  check(
    victim.readAsStringSync() == 'unchanged' && Link(leaf.path).existsSync(),
    'wrote through a symlink',
  );
  final alias = Link('${dir.parent.path}/alias')..createSync(dir.path);
  check(SummaryStore.open(alias.path, id) == null, 'accepted linked directory');
}

Future<void> libraries(String root, String cache) async {
  final sdk = File(Platform.resolvedExecutable).parent.parent.path;
  final source = File('$root/api.dart')..writeAsStringSync('void foo() {}');
  File(
    '$root/main.dart',
  ).writeAsStringSync("import 'api.dart';\nvoid main() { foo(); }");
  final files = ['api.dart', 'main.dart'];
  final first = worker.Workspace(
    root,
    sdk,
    summaries: SummaryStore.open(cache, id)!,
  );
  try {
    await first.analyze(files, 1);
    await first.collection!.scheduler.waitForIdle();
    check(first.releaseLibraries() > 0, 'no SDK libraries released');
    check(
      first.collection!.contexts.every(
        (c) => c.driver.libraryContext.loadedBundles.isEmpty,
      ),
      'still linked',
    );
    source.writeAsStringSync('\nvoid foo() {}');
    final update = await first.analyze(files, 2);
    final dynamic ws = (update['workspaces'] as List).single;
    check(
      update['base'] == 1 && ws['sites'].single[2].join(',') == '0,2,6',
      'stale call after trimming',
    );
  } finally {
    await first.dispose();
  }
  final disk = SummaryStore.open(cache, id)!;
  final second = worker.Workspace(root, sdk, summaries: disk);
  try {
    final result = await second.analyze(files, 1);
    final dynamic ws = (result['workspaces'] as List).single;
    check(
      disk.hits > 0 && ws['sites'].single[2].join(',') == '0,2,6',
      'failed warm restart',
    );
  } finally {
    await second.dispose();
  }
}

Future<void> main() async {
  final temp = Directory.systemTemp.createTempSync('dart-memory-');
  final root = Directory(temp.resolveSymbolicLinksSync());
  try {
    storage(root.createTempSync('store-'));
    await libraries(root.path, root.createTempSync('library-').path);
  } finally {
    root.deleteSync(recursive: true);
  }
}
