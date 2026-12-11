use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use pallas_codec::minicbor::{Decode, Decoder};
use pallas_primitives::{ToCanonicalJson, conway};

mod era_history;
mod redeemer;

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Draft Conway transaction text envelope from cardano-cli build or build-raw.
    #[arg(long, requires_all = ["utxo_file", "era_history_file", "system_start_ms"])]
    generate_tx: Option<PathBuf>,

    /// CBOR UTxO map from cardano-cli query utxo --output-cbor-bin.
    #[arg(long, requires = "generate_tx")]
    utxo_file: Option<PathBuf>,

    /// Text envelope from cardano-cli query era-history.
    #[arg(long, requires = "generate_tx")]
    era_history_file: Option<PathBuf>,

    /// System start, as Unix milliseconds, from the network genesis.
    #[arg(long, requires = "generate_tx")]
    system_start_ms: Option<u64>,

    /// Put this zero-based draft output last in the redeemer for the legacy spending validator.
    #[arg(long, requires = "generate_tx")]
    payment_output_index: Option<usize>,

    /// Generate a Plutus V1 redeemer (the default).
    #[arg(long = "plutus-v1")]
    _plutus_v1: bool,

    /// Write detailed script-data JSON to this file.
    #[arg(long)]
    out_file: PathBuf,
}

#[derive(serde::Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "cborHex")]
    cbor_hex: String,
}

fn read_envelope(path: &Path, types: &[&str]) -> Result<Vec<u8>> {
    let json = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let envelope: Envelope =
        serde_json::from_slice(&json).with_context(|| format!("parsing {}", path.display()))?;
    ensure!(
        types.contains(&envelope.kind.as_str()),
        "{} has envelope type {:?}; expected {}",
        path.display(),
        envelope.kind,
        types.join(", ")
    );
    hex::decode(envelope.cbor_hex)
        .with_context(|| format!("decoding cborHex in {}", path.display()))
}

fn decode_cbor<'a, T: Decode<'a, ()>>(bytes: &'a [u8]) -> Result<T> {
    let mut decoder = Decoder::new(bytes);
    let value = decoder.decode()?;
    ensure!(decoder.position() == bytes.len(), "trailing bytes in CBOR");
    Ok(value)
}

fn main() -> Result<()> {
    let args = Args::parse();
    let data = if let (Some(tx_file), Some(utxo_file), Some(history_file), Some(system_start_ms)) = (
        args.generate_tx,
        args.utxo_file,
        args.era_history_file,
        args.system_start_ms,
    ) {
        let tx_bytes = read_envelope(
            &tx_file,
            &[
                "Tx ConwayEra",
                "Witnessed Tx ConwayEra",
                "Unwitnessed Tx ConwayEra",
                "TxBodyConway",
            ],
        )?;
        let tx: conway::Tx<'_> =
            decode_cbor(&tx_bytes).with_context(|| format!("decoding {}", tx_file.display()))?;
        let utxo_bytes =
            fs::read(&utxo_file).with_context(|| format!("reading {}", utxo_file.display()))?;
        let utxos = decode_cbor(&utxo_bytes)
            .with_context(|| format!("decoding {}", utxo_file.display()))?;
        let history_bytes = read_envelope(&history_file, &["EraHistory"])?;
        let history = decode_cbor(&history_bytes)
            .with_context(|| format!("decoding {}", history_file.display()))?;
        redeemer::from_transaction(
            &tx,
            &utxos,
            &history,
            system_start_ms,
            args.payment_output_index,
        )?
    } else {
        redeemer::dummy()
    };

    fs::write(&args.out_file, data.to_json_string())
        .with_context(|| format!("writing {}", args.out_file.display()))
}
