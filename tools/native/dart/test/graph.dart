// Standalone integration test, run against the packaged AOT executable.
import 'dart:convert';
import 'dart:io';

void check(bool condition, String message) {
  if (!condition) throw StateError(message);
}

Future<void> main(List<String> args) async {
  final binary = File(args.single).absolute.path;
  final tmp = Directory.systemTemp.createTempSync('dart-graph-');
  try {
    final root = tmp.resolveSymbolicLinksSync();
    File('$root/main.dart').writeAsStringSync(r"""
part 'helpers.dart';
class Example { static void run() { helper(); } }
final deferred = () => helper();
void main() { /* 🍵 */ $target(); Example.run(); [1].forEach(consume); }
void consume(int value) {}
""");
    File('$root/helpers.dart').writeAsStringSync(r"""
part of 'main.dart';
void $target() => helper();
void helper() {}
""");
    File('$root/excluded.dart').writeAsStringSync('void other() {}');
    Future<String> run(List<String> files, {bool valid = true}) async {
      final proc = await Process.start(
        binary,
        ['--graph', root],
        environment: {
          'DART_SDK': File(Platform.resolvedExecutable).parent.parent.path,
        },
      );
      final output = proc.stdout.transform(utf8.decoder).join();
      final errors = proc.stderr.transform(utf8.decoder).join();
      proc.stdin.write(jsonEncode(files));
      await proc.stdin.close();
      check((await proc.exitCode == 0) == valid, 'unexpected worker status');
      check(!(await errors).contains(root), 'path leaked');
      return output;
    }

    final graph = jsonDecode(await run(['main.dart', 'helpers.dart']));
    final ws = graph['workspaces'].single;
    check(graph['language'] == 'dart' && graph['version'] == 3, 'protocol');
    check(
      ws['files'].length == 2 && ws['partial_files'].isEmpty,
      'selection or diagnostics',
    );
    final sites = ws['sites'] as List;
    check(sites.length == 6, 'calls: $sites');
    check(
      sites.any((e) => e[1].join(',') == '0,4,23' && e[2].join(',') == '1,2,6'),
      'Unicode column or part target: $sites',
    );
    check(ws['callbacks'].length == 2, 'deferred and argument callbacks');
    check(
      (ws['definitions'] as List).any(
        (d) => d['name'] == 'run' && d['owner'] == 'Example',
      ),
      'owner',
    );
    check(
      ws['deferred']?.single?.join(',') == '0,3,24',
      'deferred initializer call',
    );
    await run(['../outside.dart'], valid: false);
    await run(['main.dart', 'main.dart'], valid: false);
    File('$root/bad.dart').writeAsStringSync('void f(){ unknown(); }');
    final partial = jsonDecode(await run(['bad.dart']))['workspaces'].single;
    check(
      partial['partial_files'].single == 0 && partial['sites'].isEmpty,
      'partial file',
    );
  } finally {
    tmp.deleteSync(recursive: true);
  }
}
