// Check the same live process across dependency, part and selection changes.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

void check(bool condition, String message) {
  if (!condition) throw StateError(message);
}

Future<void> main(List<String> args) async {
  final tmp = Directory.systemTemp.createTempSync('dart-incremental-');
  final root = tmp.resolveSymbolicLinksSync();
  final proc = await Process.start(
    File(args.single).absolute.path,
    ['--watch', root],
    environment: {
      'DART_SDK': File(Platform.resolvedExecutable).parent.parent.path,
    },
  );
  final lines = StreamIterator(
    proc.stdout.transform(utf8.decoder).transform(const LineSplitter()),
  );
  final errors = proc.stderr.transform(utf8.decoder).join();
  try {
    final files = ['main.dart', 'api.dart', 'impl.dart', 'other.dart'];
    File(
      '$root/main.dart',
    ).writeAsStringSync("import 'api.dart';\nvoid main() { target(); }");
    final api = File('$root/api.dart')..writeAsStringSync("part 'impl.dart';");
    final part = File('$root/impl.dart')
      ..writeAsStringSync("part of 'api.dart';\nvoid target() {}");
    File('$root/other.dart').writeAsStringSync('void alone() {}');
    Future<dynamic> refresh() async {
      proc.stdin.writeln(jsonEncode(files));
      await proc.stdin.flush();
      check(await lines.moveNext(), 'worker stopped before replying');
      final graph = jsonDecode(lines.current);
      check(graph['language'] == 'dart' && graph['version'] == 3, 'protocol');
      final ws = graph['workspaces'].single;
      check(ws['files'].join(',') == files.join(','), 'selection');
      return ws;
    }

    Future<void> target(int file, int line) async {
      final ws = await refresh();
      check(ws['partial_files'].isEmpty, 'unexpected diagnostics');
      final site = ws['sites'].single;
      check(
        site[1].join(',') == '0,2,15' && site[2].join(',') == '$file,$line,6',
        'stale call target: $site',
      );
      check(
        ws['definitions'].where((d) => d['name'] == 'target').length == 1,
        'stale definition',
      );
    }

    await target(2, 2);
    part.writeAsStringSync("part of 'api.dart';\n\nvoid target() {}");
    await target(2, 3);
    part.writeAsStringSync("part of 'api.dart';\n\nvoid absent() {}");
    final broken = await refresh();
    check(
      broken['partial_files'].contains(0) && broken['sites'].isEmpty,
      'stale diagnostic or call',
    );
    api.writeAsStringSync("part 'impl.dart';\nvoid target() {}");
    await target(1, 2);
    files.removeLast();
    File('$root/other.dart').deleteSync();
    await target(1, 2);
    await proc.stdin.close();
    check(!await lines.moveNext() && await proc.exitCode == 0, 'EOF');
    check((await errors).isEmpty, 'unexpected worker errors');
  } finally {
    proc.kill();
    await lines.cancel();
    await proc.exitCode;
    tmp.deleteSync(recursive: true);
  }
}
