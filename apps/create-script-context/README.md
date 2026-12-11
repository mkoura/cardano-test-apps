# create-script-context

Generate the custom Plutus V1 redeemer expected by the Cardano context-equivalence test scripts.
Supports a single spending or minting redeemer in a Conway transaction with a Plutus V1 witness.
The output uses the detailed script-data JSON schema accepted by `cardano-cli`.

## Install and run

Install the published Linux x86-64 or ARM64 wheel (glibc 2.28+ or musl 1.2+,
including Alpine):

```sh
python -m pip install --only-binary=:all: create-script-context==0.1.0
create-script-context --plutus-v1 --out-file dummy.redeemer.json
```

Use the dummy redeemer to build an unsubmitted draft with `cardano-cli conway transaction build`
or `build-raw`. Query the UTxOs for the draft's ordinary inputs with
`cardano-cli conway query utxo --tx-in TXID#INDEX --output-cbor-bin --out-file utxos.cbor`,
repeating `--tx-in` as needed. Save the result of `cardano-cli conway query era-history` to
`era-history.json`. Use the network's genesis `systemStart`, converted to Unix milliseconds:

```sh
create-script-context --plutus-v1 --generate-tx draft.body \
  --utxo-file utxos.cbor --era-history-file era-history.json \
  --system-start-ms "$SYSTEM_START_MS" --out-file context.redeemer.json
```

Rebuild with the generated redeemer and submit the final transaction. The tool reads only the
files supplied to it, so the same command can be replayed offline. The output follows the legacy
`PV1CustomRedeemer` field order; use it with the context-equivalence scripts.
For the spending script, pass `--payment-output-index INDEX` to put the stable payment output
last in the redeemer. The legacy validator uses this position to distinguish payment from change.

## Build and release

From the workspace root, `cargo build --locked --release -p create-script-context` builds the
standalone executable. Run `make install build smoke APP=create-script-context` to build
both Linux wheels in `dist/create-script-context/` and smoke-test the native one.

See the [workspace release instructions](https://github.com/mkoura/cardano-test-apps#releasing-an-app)
for publication.
