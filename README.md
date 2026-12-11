# Cardano Test Apps

Small standalone tools for Cardano testing. Each app has its own version and
installable binary wheels.

| App | Purpose |
| --- | --- |
| [`cardano-n2n-submit`](apps/cardano-n2n-submit/) | Offer a signed Conway or Dijkstra transaction to a node over the node-to-node protocol. |
| [`create-script-context`](apps/create-script-context/) | Generate Plutus V1 redeemers for the Conway context-equivalence tests. |

## Development

Run `cargo test --locked --workspace` to test the workspace. To build wheels
and smoke-test the native one:

```sh
make install
make build smoke APP=create-script-context
```

`make build` writes both manylinux and musllinux wheels for the host
architecture to `dist/<app>/`. It installs the Rust targets if `rustup` is
available. Set `TARGET` to an installed Rust target to build just one wheel.
`make smoke` installs and runs the native wheel in a fresh virtualenv. To
smoke-test the musllinux wheel on a glibc host, pass the matching target, for
example `TARGET=x86_64-unknown-linux-musl`.

## Adding an app

Add a Cargo binary package under `apps/<name>/`. The workspace picks it up
automatically. To ship wheels, add the app's `pyproject.toml` with Maturin's
`bin` bindings and use the same name for the Cargo package, Python distribution
and executable. Add the name to the PR matrix and manual selector in
[`wheels.yml`](.github/workflows/wheels.yml). An optional `smoke.py` in the
app's directory receives the installed executable as its first argument.

## Releasing an app

Each app has its own tags, in the form `<app>-v<version>`. For example,
`create-script-context-v0.1.0` releases the `create-script-context` wheel.
Configure [PyPI Trusted Publishing](https://docs.pypi.org/trusted-publishers/adding-a-publisher/)
for each app with owner `mkoura`, repository `cardano-test-apps`, workflow
`wheels.yml`, and environment `pypi`. Run **Wheels** on the app's tag, select the
app, and enable **Publish to PyPI**. The workflow builds and publishes only that app's
manylinux (glibc 2.28+) and musllinux (musl 1.2+, including Alpine) wheels for
Linux x86-64 and ARM64. Every app gets both wheel types.

Alpine selects musllinux wheels automatically. On NixOS with a glibc Python,
you can select the statically linked musl executable explicitly with
`uv pip install --only-binary=:all: --python-platform x86_64-unknown-linux-musl <app>`
(use `aarch64-unknown-linux-musl` on ARM64).

### Publish from a local host

Put the prebuilt wheels in `dist/<app>/`, or pass
`DIST_DIR=/path/to/wheels`. In the workspace root, run:

```sh
make publish APP=create-script-context
```

The target checks all matching wheels for the app, then runs
`twine upload --skip-existing`. Previously uploaded files can stay in the
directory; any matching wheels that are missing from the destination index
will be uploaded. It uses Twine on the host's `PATH` and needs no Rust toolchain
or build environment. Use your normal Twine credentials and repository
configuration, for example `TWINE_REPOSITORY=testpypi` for a TestPyPI upload.
To use the Twine installed by `make install`, pass `TWINE=.venv/bin/twine`.
