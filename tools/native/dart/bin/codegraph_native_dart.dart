// Complete graph worker. The host selects paths and enforces the process budget.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:analyzer/dart/analysis/analysis_context_collection.dart';
import 'package:analyzer/dart/analysis/results.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/dart/ast/visitor.dart';
import 'package:analyzer/dart/element/element.dart';
import 'package:analyzer/dart/element/type.dart';
// The public collection factory does not expose a byte-store budget.
// Check the store and library driver APIs when upgrading the pinned analyzer.
import 'package:analyzer/src/dart/analysis/analysis_context_collection.dart'
    show AnalysisContextCollectionImpl;
import 'package:analyzer/src/dart/analysis/byte_store.dart'
    show ByteStore, MemoryCachingByteStore, NullByteStore;
import 'package:path/path.dart' as p;

import '../lib/idle.dart';
import '../lib/sdk_cache.dart';
import '../lib/summaries.dart';

typedef Location = (int, int); // File index and UTF-16 offset.

class Source {
  final String text;
  // A later patch can call a declaration in an unchanged file.
  final targets = <int>{};
  final List<int> starts;
  Source(this.text)
    : starts = [0, for (final m in '\n'.allMatches(text)) m.end];

  int line(int offset) {
    var lo = 0, hi = starts.length;
    while (lo + 1 < hi) {
      final mid = (lo + hi) ~/ 2;
      if (starts[mid] <= offset) {
        lo = mid;
      } else {
        hi = mid;
      }
    }
    return lo;
  }

  List<int> point(Location at) {
    final i = line(at.$2);
    return [at.$1, i + 1, 1 + text.substring(starts[i], at.$2).runes.length];
  }
}

class Graph {
  final List<String> files;
  final Map<String, int> ids;
  final sources = <int, Source>{};
  final definitions = <Location, Map<String, Object>>{};
  final calls =
      <
        Location,
        ({Location from, Location target, bool callback, bool inClosure})
      >{};
  final partial = <int>{};
  final libraryUnits = <int, Set<int>>{};

  // Analyzer invalidation follows imports. Also refresh every part of an
  // affected library, including parts detached by the latest edit.
  void invalidate(Set<int> affected) {
    for (final id in affected.toList()) {
      affected.addAll(libraryUnits[id] ?? const {});
    }
    for (final id in affected) {
      sources.remove(id);
      partial.remove(id);
      libraryUnits.remove(id);
    }
    definitions.removeWhere((key, _) => affected.contains(key.$1));
    calls.removeWhere((key, _) => affected.contains(key.$1));
  }

  Graph(this.files, String root)
    : ids = {for (var i = 0; i < files.length; ++i) p.join(root, files[i]): i};

  List<int> point(Location at) => sources[at.$1]!.point(at);

  Map<String, Object> finish(Set<int>? changed, {required bool compact}) {
    if (compact) {
      for (final (file, offset) in definitions.keys) {
        sources[file]!.targets.add(offset);
      }
    }
    bool include(int file) => changed == null || changed.contains(file);
    final sites = <Object>[], callbacks = <Object>[], delayed = <Object>[];
    for (final entry in calls.entries) {
      if (!include(entry.key.$1)) continue;
      final call = entry.value;
      final target = call.target;
      final known = compact
          ? sources[target.$1]?.targets.contains(target.$2) ?? false
          : definitions.containsKey(target);
      if (!known) {
        partial.add(entry.key.$1);
        continue;
      }
      final site = point(entry.key);
      sites.add([point(call.from), site, point(call.target)]);
      if (call.callback) callbacks.add(site);
      if (call.inClosure) delayed.add(site);
    }
    final records = <String, Object>{
      'files': changed == null ? files : const <String>[],
      'definitions': [
        for (final d in definitions.entries)
          if (include(d.key.$1)) d.value,
      ],
      'sites': sites,
      'callbacks': callbacks,
      'deferred': delayed,
      'partial': false,
      'partial_files': partial.where(include).toList()..sort(),
    };
    if (compact) {
      definitions.clear();
      calls.clear();
    }
    return records;
  }
}

class Collector extends RecursiveAstVisitor<void> {
  final Graph graph;
  final int file;
  Location? caller;
  bool initializer = false, deferred = false;

  Collector(this.graph, this.file);

  // Keep closures under their enclosing callable. A closure in a field or
  // top-level initializer can be called immediately or saved for later.
  void scope(
    AstNode node,
    int offset,
    String name,
    String owner, {
    bool init = false,
  }) {
    final saved = (caller, initializer, deferred);
    final key = (file, offset);
    caller = key;
    initializer = init;
    deferred = false;
    final source = graph.sources[file]!;
    if (offset < 0 || offset >= source.text.length || name.isEmpty) {
      graph.partial.add(file);
      caller = null;
    } else {
      graph.definitions[key] = {
        'at': source.point(key),
        'name': name,
        'owner': owner,
        'end': 1 + source.line(node.end - 1),
        'test': graph.files[file].endsWith('_test.dart'),
      };
    }
    node.visitChildren(this);
    caller = saved.$1;
    initializer = saved.$2;
    deferred = saved.$3;
  }

  void type(AstNode node, InterfaceElement? element) {
    if (element != null) {
      for (final ctor in element.constructors) {
        if (!ctor.isPrimary && !ctor.isOriginImplicitDefault) continue;
        final name = ctor.name;
        final named = name != null && name != 'new';
        scope(
          node,
          ctor.firstFragment.offset,
          named ? name : element.displayName,
          named ? element.displayName : '',
        );
        return;
      }
    }
    node.visitChildren(this);
  }

  @override
  void visitClassDeclaration(ClassDeclaration n) =>
      type(n, n.declaredFragment?.element);
  @override
  void visitEnumDeclaration(EnumDeclaration n) =>
      type(n, n.declaredFragment?.element);
  @override
  void visitExtensionTypeDeclaration(ExtensionTypeDeclaration n) =>
      type(n, n.declaredFragment?.element);

  @override
  void visitConstructorDeclaration(ConstructorDeclaration n) {
    final f = n.declaredFragment;
    if (f == null) return super.visitConstructorDeclaration(n);
    final owner = f.element.enclosingElement.displayName;
    final name = f.element.name;
    final named = name != null && name != 'new';
    scope(n, f.offset, named ? name : owner, named ? owner : '');
  }

  @override
  void visitMethodDeclaration(MethodDeclaration n) {
    final f = n.declaredFragment;
    scope(
      n,
      f?.offset ?? n.name.offset,
      n.name.lexeme,
      f?.element.enclosingElement?.displayName ?? '',
    );
  }

  @override
  void visitFunctionDeclaration(FunctionDeclaration n) {
    scope(n, n.declaredFragment?.offset ?? n.name.offset, n.name.lexeme, '');
  }

  @override
  void visitVariableDeclaration(VariableDeclaration n) {
    final list = n.parent?.parent;
    if (n.initializer != null &&
        (list is FieldDeclaration || list is TopLevelVariableDeclaration)) {
      final owner = list is FieldDeclaration
          ? n.declaredFragment?.element.enclosingElement?.displayName ?? ''
          : '';
      scope(n, n.name.offset, n.name.lexeme, owner, init: true);
    } else {
      super.visitVariableDeclaration(n);
    }
  }

  @override
  void visitFunctionExpression(FunctionExpression n) {
    final old = deferred;
    if (initializer && !deferred) {
      AstNode expression = n;
      while (expression.parent is ParenthesizedExpression) {
        expression = expression.parent!;
      }
      final invocation = expression.parent;
      deferred =
          invocation is! FunctionExpressionInvocation ||
          invocation.function != expression;
    }
    super.visitFunctionExpression(n);
    deferred = old;
  }

  void add(int offset, Element? element, {bool argument = false}) {
    if (element is! ExecutableElement || element is PropertyAccessorElement)
      return;
    final fragment = element.baseElement.firstFragment;
    final target = graph.ids[fragment.libraryFragment.source.fullName];
    if (target == null) return;
    final from = caller;
    if (from == null || offset < from.$2) {
      graph.partial.add(file);
      return;
    }
    graph.calls[(file, offset)] = (
      from: from,
      target: (target, fragment.offset),
      callback: argument || deferred,
      inClosure: deferred && !argument,
    );
  }

  @override
  void visitMethodInvocation(MethodInvocation n) {
    add(n.methodName.offset, n.methodName.element);
    super.visitMethodInvocation(n);
  }

  @override
  void visitFunctionExpressionInvocation(FunctionExpressionInvocation n) {
    add(n.function.offset, n.element);
    super.visitFunctionExpressionInvocation(n);
  }

  @override
  void visitInstanceCreationExpression(InstanceCreationExpression n) {
    final c = n.constructorName;
    add(c.name?.offset ?? c.type.name.offset, c.element);
    super.visitInstanceCreationExpression(n);
  }

  @override
  void visitSuperConstructorInvocation(SuperConstructorInvocation n) {
    add(n.constructorName?.offset ?? n.superKeyword.offset, n.element);
    super.visitSuperConstructorInvocation(n);
  }

  @override
  void visitRedirectingConstructorInvocation(
    RedirectingConstructorInvocation n,
  ) {
    add(n.constructorName?.offset ?? n.thisKeyword.offset, n.element);
    super.visitRedirectingConstructorInvocation(n);
  }

  @override
  void visitArgumentList(ArgumentList n) {
    for (final arg in n.arguments) {
      final expr = arg.argumentExpression;
      if (expr is ConstructorReference) {
        final c = expr.constructorName;
        add(c.name?.offset ?? c.type.name.offset, c.element, argument: true);
      } else if (expr.staticType is FunctionType) {
        final name = switch (expr) {
          SimpleIdentifier id => id,
          PrefixedIdentifier p => p.identifier,
          PropertyAccess p => p.propertyName,
          _ => null,
        };
        if (name != null) add(name.offset, name.element, argument: true);
      }
    }
    super.visitArgumentList(n);
  }
}

Graph selection(String root, List<String> files) {
  for (final name in files) {
    if (p.isAbsolute(name) ||
        !name.endsWith('.dart') ||
        p.normalize(name) != name ||
        !p.isWithin(root, p.join(root, name))) {
      throw const FormatException();
    }
  }
  final graph = Graph(files, root);
  if (files.isEmpty || graph.ids.length != files.length)
    throw const FormatException();
  return graph;
}

class Workspace {
  final String root, sdk;
  AnalysisContextCollectionImpl? collection;
  final ByteStore? summaries;
  int? recent;
  Graph? previous;
  late DateTime lastPass;

  Workspace(this.root, this.sdk, {this.summaries});

  // Loading a Flutter import can pull in the entire framework. Never
  // remove individual libraries from the middle of its dependency graph.
  // Drop linked elements as a group, keeping file state for invalidation.
  int releaseLibraries() {
    final contexts = collection;
    if (contexts == null || contexts.scheduler.isWorking) return 0;
    var count = 0;
    for (final context in contexts.contexts) {
      final driver = context.driver;
      final bundles = driver.libraryContext.loadedBundles;
      final imports = bundles.expand((cycle) => cycle.libraryUris);
      final sdkCount = imports
          .where(
            (uri) =>
                uri.scheme == 'dart' ||
                (uri.scheme == 'package' && uri.path.startsWith('flutter/')),
          )
          .length;
      if (sdkCount == 0) continue;
      driver.clearLibraryContext();
      count += sdkCount;
    }
    return count;
  }

  // Keep only the last edited library's dependency chain ready for the
  // next edit. No resolved AST or published graph is kept by this request.
  Future<void> trim() async {
    final contexts = collection;
    final graph = previous;
    if (contexts == null || graph == null) return;
    // Prefer the owning library of an edited part. Before the first edit,
    // retain the entry point of the first resolved library.
    final id = recent ?? graph.libraryUnits.keys.firstOrNull;
    final owner = graph.libraryUnits[id]?.firstOrNull;
    if (releaseLibraries() == 0) return;
    try {
      if (owner != null) {
        final path = p.join(root, graph.files[owner]);
        final session = contexts.contextFor(path).currentSession;
        final uri = session.uriConverter.pathToUri(path);
        if (uri != null) await session.getLibraryByUri(uri.toString());
      }
    } on Exception {
      // If speculative loading failed, rebuild on the next real request.
      await dispose();
    }
    reclaimIdleMemory();
  }

  Future<void> dispose() async {
    recent = null;
    final old = collection;
    collection = null;
    previous = null;
    await old?.dispose();
  }

  Future<Map<String, Object>> analyze(List<String> files, int? revision) async {
    final started = DateTime.now();
    Set<int>? changed;
    var graph = previous;
    if (graph == null ||
        files.length != graph.files.length ||
        files.indexed.any((item) => graph!.files[item.$1] != item.$2)) {
      graph = selection(root, files);
      await dispose();
      collection = AnalysisContextCollectionImpl(
        // Discard older serialized summaries instead of retaining every
        // previous revision for the lifetime of the analysis context.
        byteStore: revision == null
            ? null
            : MemoryCachingByteStore(
                summaries ?? NullByteStore(),
                4 * 1024 * 1024,
              ),
        // Avoid constructing contexts for excluded packages and examples.
        includedPaths: graph.ids.keys.toList(),
        sdkPath: sdk,
      );
      previous = graph;
    } else {
      final affected = await refresh(graph, collection!);
      if (revision != null) changed = affected;
    }
    await resolve(graph, collection!);
    lastPass = started;
    return {
      'version': 3,
      'language': 'dart',
      if (revision != null) 'revision': revision,
      if (revision != null && changed != null) ...{
        'base': revision - 1,
        'replace': changed.toList()..sort(),
      },
      'workspaces': [graph.finish(changed, compact: revision != null)],
    };
  }

  Future<Set<int>> refresh(
    Graph graph,
    AnalysisContextCollectionImpl contexts,
  ) async {
    // Compare contents, including same-size writes and atomic replacements.
    final changes = [
      for (final entry in graph.ids.entries)
        if (graph.sources[entry.value]?.text !=
            File(entry.key).readAsStringSync())
          entry.key,
    ];
    // The driver's import graph also includes unselected barrels, parts and
    // path dependencies. Check only files it actually loaded, excluding the
    // SDK. Compare contents on timestamp ties and after atomic replacement.
    final checked = <String>{};
    final sdkPrefix = '$sdk${Platform.pathSeparator}';
    final since = lastPass.millisecondsSinceEpoch;
    for (final context in contexts.contexts) {
      for (final known in context.driver.knownFiles) {
        final path = known.path;
        if (known.uri.scheme == 'dart' ||
            path.startsWith(sdkPrefix) ||
            !path.endsWith('.dart') ||
            graph.ids.containsKey(path) ||
            !checked.add(path))
          continue;
        final stat = FileStat.statSync(path);
        final exists = stat.type == FileSystemEntityType.file;
        if (exists != known.exists ||
            (exists &&
                (stat.modified.millisecondsSinceEpoch >= since ||
                    stat.changed.millisecondsSinceEpoch >= since) &&
                File(path).readAsStringSync() != known.content)) {
          changes.add(path);
        }
      }
    }
    if (changes.isEmpty) return {};
    recent = graph.ids[changes.first];
    final affected = changes
        .map((path) => graph.ids[path])
        .whereType<int>()
        .toSet();
    for (final context in contexts.contexts) {
      for (final path in changes) {
        context.changeFile(path);
      }
      final paths = await context.applyPendingFileChanges();
      affected.addAll(paths.map((path) => graph.ids[path]).whereType<int>());
    }
    graph.invalidate(affected);
    return affected;
  }

  Future<void> resolve(Graph graph, AnalysisContextCollection contexts) async {
    for (final entry in graph.ids.entries) {
      if (graph.sources.containsKey(entry.value)) continue;
      final session = contexts.contextFor(entry.key).currentSession;
      final library = await session.getResolvedLibraryContaining(entry.key);
      if (library is! ResolvedLibraryResult) {
        graph.partial.add(entry.value);
        continue;
      }
      final members = {
        for (final unit in library.units)
          if (graph.ids[unit.path] case final int id) id,
      };
      for (final unit in library.units) {
        final id = graph.ids[unit.path];
        if (id == null || graph.sources.containsKey(id)) continue;
        graph.libraryUnits[id] = members;
        graph.sources[id] = Source(unit.content);
        if (unit.diagnostics.any((d) => d.severity.name == 'error'))
          graph.partial.add(id);
        unit.unit.accept(Collector(graph, id));
      }
    }
    if (graph.sources.isEmpty) throw StateError('No resolved libraries');
    for (final id in graph.ids.values) {
      if (!graph.sources.containsKey(id)) graph.partial.add(id);
    }
  }
}

Future<void> main(List<String> args) async {
  try {
    final sdk = Platform.environment['DART_SDK'];
    if (args.length != 2 ||
        !const {'--graph', '--watch', '--prepare-sdk'}.contains(args.first) ||
        sdk == null ||
        !p.isAbsolute(sdk) ||
        !File(p.join(sdk, 'lib/core/core.dart')).existsSync()) {
      throw const FormatException();
    }
    final root = p.canonicalize(args.last);
    if (args.first == '--prepare-sdk') {
      final count = await prepareSdk(sdk, root);
      stdout.writeln(jsonEncode({'summaries': count}));
      return;
    }
    final deltas =
        args.first == '--watch' &&
        Platform.environment['CODEGRAPH_DART_DELTAS'] == '1';
    ByteStore? store;
    if (deltas) {
      store = SummaryStore.open(
        Platform.environment['CODEGRAPH_DART_CACHE'],
        Platform.environment['CODEGRAPH_DART_CACHE_ID'],
      );
      final prepared = sdkStore(sdk);
      if (prepared != null)
        store = ProjectStore(store ?? NullByteStore(), prepared);
    }
    final workspace = Workspace(root, sdk, summaries: store);
    var revision = 0;
    var selected = <String>[];
    Timer? eviction, trim;
    Future<void>? maintenance;
    final idleMs =
        int.tryParse(
          Platform.environment['CODEGRAPH_DART_CONTEXT_IDLE_MS'] ?? '',
        ) ??
        60000;
    try {
      final input = stdin.transform(utf8.decoder);
      final requests = args.first == '--watch'
          ? input.transform(const LineSplitter())
          : Stream.value(await input.join());
      await for (final request in requests) {
        trim?.cancel();
        eviction?.cancel();
        await maintenance;
        final files = (jsonDecode(request) as List).cast<String>();
        if (!deltas || files.isNotEmpty) selected = files;
        final reply = await workspace.analyze(
          selected,
          deltas ? ++revision : null,
        );
        stdout.writeln(jsonEncode(reply));
        await stdout.flush();
        if (deltas) {
          // Preserve rapid edits. Shorter context timeouts already reclaim
          // the whole driver and need no intermediate timer.
          if (idleMs > 5000) {
            trim = Timer(const Duration(seconds: 5), () {
              maintenance = workspace.trim();
            });
          }
          // Only the selection survives eviction. The next request publishes
          // a new base even if the caller reused the same file list.
          eviction = Timer(Duration(milliseconds: idleMs), () {
            final pending = maintenance;
            maintenance = () async {
              await pending;
              await workspace.dispose();
              reclaimIdleMemory();
            }();
          });
        }
      }
    } finally {
      trim?.cancel();
      eviction?.cancel();
      await maintenance;
      await workspace.dispose();
    }
  } catch (_) {
    stderr.writeln(
      args.firstOrNull == '--prepare-sdk'
          ? 'SDK preparation failed. Check DART_SDK, Flutter package configuration and private cache permissions.'
          : 'Dart Native analysis failed',
    );
    exitCode = 1;
  }
}
