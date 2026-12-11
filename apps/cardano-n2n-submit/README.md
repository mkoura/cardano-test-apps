# cardano-n2n-submit

Offer one signed Conway or Dijkstra transaction to a Cardano node over the
`TxSubmission2` node-to-node mini-protocol. The tool reads the era from the
signed file, and the node pulls the transaction over its TCP peer port.

## Install and run

The PyPI package ships Linux x86-64 and ARM64 wheels for glibc 2.28 or newer.
Starting with 0.1.1, it also ships wheels for musl 1.2 or newer, including Alpine.
Python 3.10 or newer can install the wheel. The executable is a standalone Rust
binary.

```sh
python -m pip install --only-binary=:all: cardano-n2n-submit
cardano-n2n-submit \
  --peer 127.0.0.1:3001 \
  --network-magic 42 \
  --tx-file spend.signed
```

Use your cluster's peer port and network magic. Pass a signed
`cardano-cli` transaction text envelope. The default 120-second deadline
allows for a node's initial transaction submission delay. Set
`--timeout-secs` to override it.

On success, the tool prints a JSON object with `tx_id` and
`status: "acknowledged"`. An acknowledgment means the peer pulled the
transaction and acknowledged its ID. Check the ledger separately for
inclusion. On failure, the tool exits nonzero and prints the error to stderr.

For phase-2 collateral tests, use `cardano-cli <era> transaction build-raw`
with explicit execution units, a failing Plutus script, and valid collateral.
Omit `--script-invalid` so the receiving node determines phase-2 validity.
After submission, check the collateral spend and return, and verify that
ordinary inputs and outputs were unaffected.

## Build and release

From the [workspace root](https://github.com/mkoura/cardano-test-apps),
run `cargo build --locked --release -p cardano-n2n-submit`
to build the executable from source, or build and test a wheel:

```sh
make install
make build smoke APP=cardano-n2n-submit
```

To cross-build the ARM64 wheel on x86-64, install the `aarch64-unknown-linux-gnu`
Rust target and pass it as `TARGET` to `make build`. For a musllinux wheel, install
and pass the corresponding `-linux-musl` target. Use that same `TARGET` for
`make smoke` on the target architecture.

See the [workspace release instructions](https://github.com/mkoura/cardano-test-apps#releasing-an-app).
To upload prebuilt wheels from a publishing host, run
`make publish APP=cardano-n2n-submit` from the workspace root.
