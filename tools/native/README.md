# Native updates

Language adapters select the source and version. Use Python 3.12+ and Git for maintenance. Keep
upstream sources on local branches only. Always stage in a new directory.

```text
adapter pins → verified source → original → ordered patches → mod → worker checks → host
```

Use [Rust](../rust-native/README.md) or [Python](../python-native/README.md) to prepare a candidate.
Both use the same source checks, patch runner and isolated Cargo builds. Patches use paths relative
to the source tree without a prefix. Apply them only to disposable trees.

## Compare workers

Run from the repository root on an unchanged trusted project. Pass the same JSON input that the host
gives the worker. For Python it is an array of relative file paths. For Rust omit the input and
optionally repeat `--workspace relative/path`.

```sh
python3 tools/native/compare.py "$OLD" "$NEW" "$PROJECT" --input "$FILES" --repeat 3
```

The command alternates execution order and emits JSON. It reports unique unordered pairs, pairs with
unconditional evidence, callbacks, partial files and changes to call locations or endpoints. Use
`--strict` to reject any graph change. A protocol mismatch or an unstable graph fails the run.
Timing includes process startup and output, excluding comparison. Peak RSS measures the worker
process on macOS or Linux. Separate child processes are outside this metric. Compare the accepted
binary against the candidate as well as original against mod. Review each regression before
promoting a pin. Never infer correctness from pair counts alone.
