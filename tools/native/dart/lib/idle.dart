import 'dart:ffi';

// The Dart embedder API documents this notification for a working set
// that just shrank significantly. A normal FFI call keeps a current
// isolate and lets the VM perform a collection. Never use a leaf call.
void Function()? _lookup() {
  try {
    final executable = DynamicLibrary.executable();
    if (!executable.providesSymbol('Dart_NotifyDestroyed')) return null;
    return executable.lookupFunction<Void Function(), void Function()>(
      'Dart_NotifyDestroyed',
    );
  } on ArgumentError {
    return null;
  } on UnsupportedError {
    return null;
  }
}

final _notify = _lookup();

// A runtime without the optional export still reclaims memory on its
// normal GC schedule.
void reclaimIdleMemory() => _notify?.call();
