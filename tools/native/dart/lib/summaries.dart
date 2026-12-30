// The analyzer's linked keys include transitive API signatures. Store only
// these summaries, never mutable driver state or per-file diagnostics.
import 'dart:io';
import 'dart:typed_data';

import 'package:analyzer/src/dart/analysis/byte_store.dart';
import 'package:analyzer/src/dart/analysis/file_byte_store.dart'
    show FileByteStoreValidator;
import 'package:path/path.dart' as p;

class SummaryStore implements ByteStore {
  static const _maxEntry = 32 << 20;
  static const _maxFiles = 2048;
  static final _key = RegExp(r'^[0-9a-f]{16,64}\.linked$');
  static final _name = RegExp(r'^v1-[0-9a-f]{16}-[0-9a-f]{16,64}\.linked$');
  static final _temporary = RegExp(
    r'^v1-[0-9a-f]{16}-[0-9a-f]{16,64}\.linked\.tmp-[0-9]+$',
  );
  static final _validator = FileByteStoreValidator();
  final Directory _dir;
  final String _prefix;
  final int _budget;
  final _sizes = <String, int>{};
  int _used = 0;
  int hits = 0;

  SummaryStore._(this._dir, this._prefix, this._budget);

  // Rust supplies an owner-only directory in the project cache. Reject
  // links and non-canonical paths even for direct worker invocations.
  static SummaryStore? open(
    String? path,
    String? identity, {
    int budget = 96 << 20,
    bool cleanTemporary = true,
  }) {
    if (path == null ||
        identity == null ||
        !RegExp(r'^[0-9a-f]{16}$').hasMatch(identity))
      return null;
    try {
      final dir = Directory(path);
      if (!p.isAbsolute(path) ||
          dir.resolveSymbolicLinksSync() != path ||
          dir.statSync().mode & 0x3f != 0)
        return null;
      final result = SummaryStore._(dir, 'v1-$identity-', budget);
      final entries = <({String name, int size, DateTime time})>[];
      for (final file in dir.listSync(followLinks: false)) {
        if (file is! File) continue;
        final name = p.basename(file.path);
        if (!_name.hasMatch(name)) {
          if (cleanTemporary && _temporary.hasMatch(name))
            _removeAbandoned(file);
          continue;
        }
        final stat = file.statSync();
        if (stat.type != FileSystemEntityType.file) continue;
        entries.add((name: name, size: stat.size, time: stat.modified));
        if (entries.length > _maxFiles + 1) return null;
      }
      entries.sort((a, b) => a.time.compareTo(b.time));
      for (final e in entries) {
        result._sizes[e.name] = e.size;
        result._used += e.size;
      }
      return result;
    } on FileSystemException {
      return null;
    }
  }

  // Allow time between exclusive creation and locking. An active writer
  // retains its exclusive lock through the atomic rename, even on slow disks.
  static void _removeAbandoned(File file) {
    try {
      if (DateTime.now().difference(file.lastModifiedSync()) <
          const Duration(minutes: 5))
        return;
      final handle = file.openSync();
      try {
        handle.lockSync(FileLock.shared);
        file.deleteSync();
      } finally {
        handle.closeSync();
      }
    } on FileSystemException {
      // A concurrent writer or cleaner owns this entry.
    }
  }

  bool get _available {
    try {
      return _dir.resolveSymbolicLinksSync() == _dir.path &&
          _dir.statSync().mode & 0x3f == 0;
    } on FileSystemException {
      return false;
    }
  }

  @override
  Uint8List? get(String key) {
    final name = '$_prefix$key';
    final size = _sizes[name];
    if (size == null || size > _maxEntry || !_key.hasMatch(key)) return null;
    try {
      final path = p.join(_dir.path, name);
      if (!_available ||
          FileSystemEntity.typeSync(path, followLinks: false) !=
              FileSystemEntityType.file)
        return null;
      final file = File(path);
      if (file.lengthSync() != size) return null;
      final bytes = _validator.getData(file.readAsBytesSync());
      if (bytes == null || bytes.length <= name.length) return null;
      for (var i = 0; i < name.length; i++) {
        if (bytes[i] != name.codeUnitAt(i)) return null;
      }
      hits++;
      return bytes.sublist(name.length);
    } on FileSystemException {
      return null;
    }
  }

  @override
  Uint8List putGet(String key, Uint8List bytes) {
    if (bytes.length < 4096 || !_key.hasMatch(key)) return bytes;
    final name = '$_prefix$key';
    final size = bytes.length + name.length + 4;
    if (size > _budget || size > _maxEntry || !_available) return bytes;
    final file = File(p.join(_dir.path, name));
    final temp = File('${file.path}.tmp-$pid');
    try {
      final type = FileSystemEntity.typeSync(file.path, followLinks: false);
      if (type != FileSystemEntityType.notFound &&
          type != FileSystemEntityType.file)
        return bytes;
      while (_sizes.isNotEmpty &&
          (_used + size > _budget || _sizes.length >= _maxFiles)) {
        final oldest = _sizes.keys.first;
        final victim = File(p.join(_dir.path, oldest));
        if (FileSystemEntity.typeSync(victim.path, followLinks: false) ==
            FileSystemEntityType.file)
          victim.deleteSync();
        _used -= _sizes.remove(oldest)!;
      }
      // A reader sees a complete record or a miss after interruption.
      temp.createSync(exclusive: true);
      try {
        final data = Uint8List(name.length + bytes.length)
          ..setAll(0, name.codeUnits)
          ..setAll(name.length, bytes);
        final handle = temp.openSync(mode: FileMode.writeOnly);
        try {
          handle.lockSync(FileLock.exclusive);
          handle.writeFromSync(_validator.wrapData(data));
          temp.renameSync(file.path);
        } finally {
          handle.closeSync();
        }
        _used -= _sizes.remove(name) ?? 0;
        _sizes[name] = size;
        _used += size;
      } finally {
        if (temp.existsSync()) temp.deleteSync();
      }
    } on FileSystemException {
      // Cache misses and write failures never prevent source analysis.
    }
    return bytes;
  }

  @override
  void release(Iterable<String> keys) {}
}
