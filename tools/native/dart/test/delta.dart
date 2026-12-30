// Check the opt-in protocol independently from the legacy watch fixture.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

void expect(bool condition, String why) {
  if (!condition) throw StateError(why);
}

Future<void> main(List<String> args) async {
  final dir = Directory.systemTemp.createTempSync('dart-delta-');
  final root = dir.resolveSymbolicLinksSync();
  final proc = await Process.start(
    File(args.single).absolute.path,
    ['--watch', root],
    environment: {
      'DART_SDK': File(Platform.resolvedExecutable).parent.parent.path,
      'CODEGRAPH_DART_DELTAS': '1',
    },
  );
  final lines = StreamIterator(
    proc.stdout.transform(utf8.decoder).transform(const LineSplitter()),
  );
  try {
    final api = File('$root/api.dart')..writeAsStringSync('void foo() {}');
    File(
      '$root/client.dart',
    ).writeAsStringSync("import 'api.dart';\nvoid main() { foo(); }");
    File('$root/unrelated.dart').writeAsStringSync('void other() {}');
    var sequence = 0;
    Future<dynamic> read(List<String> files) async {
      proc.stdin.writeln(jsonEncode(files));
      await proc.stdin.flush();
      expect(await lines.moveNext(), 'missing graph');
      final r = jsonDecode(lines.current);
      expect(r['revision'] == ++sequence, 'missing revision');
      return r;
    }

    final start = await read(['api.dart', 'client.dart', 'unrelated.dart']);
    expect(
      start['base'] == null &&
          start['workspaces'].single['definitions'].length == 3,
      'initial graph',
    );
    api.writeAsStringSync('\nvoid foo() {}');
    final patch = await read([]);
    final ws = patch['workspaces'].single;
    expect(
      patch['base'] == 1 && patch['replace'].join(',') == '0,1',
      'affected set',
    );
    expect(
      ws['files'].isEmpty &&
          ws['definitions'].length == 2 &&
          ws['sites'].single[2].join(',') == '0,2,6',
      'cross-file patch',
    );
    final noop = await read([]);
    expect(
      noop['base'] == 2 &&
          noop['replace'].isEmpty &&
          noop['workspaces'].single['sites'].isEmpty,
      'no-op',
    );
    final reset = await read(['client.dart', 'api.dart']);
    expect(
      reset['base'] == null && reset['workspaces'].single['files'].length == 2,
      'new selection',
    );
    await proc.stdin.close();
    expect(!await lines.moveNext() && await proc.exitCode == 0, 'EOF');
  } finally {
    proc.kill();
    await lines.cancel();
    await proc.exitCode;
    dir.deleteSync(recursive: true);
  }
}
