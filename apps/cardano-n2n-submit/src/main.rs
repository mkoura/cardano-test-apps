use std::{fs, num::NonZeroU64, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use pallas_codec::minicbor::{self, Decoder, data::Type};
use pallas_crypto::hash::Hasher;
use pallas_network::{
    facades::PeerClient,
    miniprotocols::txsubmission::{EraTxBody, EraTxId, Request, TxIdAndSize},
};
use serde::Deserialize;
use serde_json::json;
use tokio::{
    runtime::{Builder, Handle},
    sync::Notify,
};

#[derive(Parser)]
#[command(about = "Offer one signed Conway or Dijkstra transaction to a Cardano node over TCP")]
struct Args {
    /// Node-to-node address, for example 127.0.0.1:3001.
    #[arg(long)]
    peer: String,

    /// Network magic from the target cluster's Shelley genesis.
    #[arg(long)]
    network_magic: u32,

    /// Signed transaction text envelope from cardano-cli.
    #[arg(long)]
    tx_file: PathBuf,

    /// Deadline in seconds for the handshake and transaction exchange.
    #[arg(long, default_value = "120")]
    timeout_secs: NonZeroU64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
enum Era {
    #[serde(rename = "Tx ConwayEra", alias = "Witnessed Tx ConwayEra")]
    Conway,
    #[serde(rename = "Tx DijkstraEra", alias = "Witnessed Tx DijkstraEra")]
    Dijkstra,
}

impl Era {
    fn wire_tag(self) -> u16 {
        // The hard-fork index in node-to-node GenTx and GenTxId, not the block era tag.
        match self {
            Self::Conway => 6,
            Self::Dijkstra => 7,
        }
    }
}

#[derive(Deserialize)]
struct TextEnvelope {
    #[serde(rename = "type")]
    era: Era,
    #[serde(rename = "cborHex")]
    cbor_hex: String,
}

struct Transaction {
    id: EraTxId,
    body: EraTxBody,
    wire_size: u32,
}

impl Transaction {
    fn from_cbor(era: Era, mut cbor: Vec<u8>) -> Result<Self> {
        let mut decoder = Decoder::new(&cbor);
        let fields = decoder.array()?;
        ensure!(
            matches!(
                (era, fields),
                (Era::Conway, Some(4)) | (Era::Dijkstra, Some(3 | 4))
            ),
            "expected the standalone {era:?} transaction format"
        );
        let header_len = decoder.position();
        ensure!(
            matches!(decoder.datatype()?, Type::Map | Type::MapIndef),
            "expected a transaction body map"
        );
        decoder.skip()?;
        let wire_tag = era.wire_tag();
        let id = EraTxId(
            wire_tag,
            Hasher::<256>::hash(&cbor[header_len..decoder.position()]).to_vec(),
        );
        decoder.skip()?; // witnesses

        let leading_flag =
            fields == Some(4) && (era == Era::Conway || decoder.datatype()? == Type::Bool);
        let mut dijkstra_flag = None;
        if leading_flag {
            let index = decoder.position();
            let valid = decoder.bool()?;
            if era == Era::Dijkstra {
                ensure!(valid, "a legacy Dijkstra validity flag must be true");
                dijkstra_flag = Some(index);
            }
        }
        decoder.skip()?; // auxiliary data
        if fields == Some(4) && !leading_flag {
            dijkstra_flag = Some(decoder.position());
            decoder.bool()?;
        }
        ensure!(
            decoder.position() == cbor.len(),
            "trailing transaction data"
        );

        if let Some(index) = dijkstra_flag {
            // Use Dijkstra's three-field mempool encoding without re-encoding any fields.
            cbor.remove(index);
            cbor.splice(..header_len, [0x83]);
        }
        let body = EraTxBody(wire_tag, cbor);
        // The size in TxSubmission includes the CBOR-in-CBOR and era wrappers.
        let wire_size = u32::try_from(minicbor::to_vec(&body)?.len())?;
        Ok(Self {
            id,
            body,
            wire_size,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Handshake,
    IdRequest,
    BodyRequest,
    Acknowledgement,
    Drain,
}

impl Stage {
    fn description(self) -> &'static str {
        match self {
            Self::Handshake => "connecting and negotiating the node-to-node handshake",
            Self::IdRequest => "waiting for the peer to request a transaction ID",
            Self::BodyRequest => "waiting for the peer to request the transaction body",
            Self::Acknowledgement => "waiting for the peer to acknowledge the transaction ID",
            Self::Drain => "draining the node-to-node multiplexer",
        }
    }
}

async fn offer(args: &Args, tx: &Transaction, stage: &mut Stage) -> Result<()> {
    let mut peer = PeerClient::connect(args.peer.as_str(), u64::from(args.network_magic)).await?;
    let client = peer.txsubmission();
    client.send_init().await?;
    *stage = Stage::IdRequest;

    loop {
        let request = client.next_request().await?;
        let blocking = matches!(&request, Request::TxIds(..));
        match request {
            Request::TxIds(acknowledged, requested)
            | Request::TxIdsNonBlocking(acknowledged, requested) => {
                if acknowledged != 0 {
                    ensure!(acknowledged == 1, "peer acknowledged more IDs than offered");
                    ensure!(
                        *stage == Stage::Acknowledgement,
                        "peer acknowledged an ID without pulling the transaction body"
                    );
                    if blocking {
                        client.send_done().await?;
                    }
                    return Ok(());
                }

                if *stage == Stage::IdRequest && requested > 0 {
                    client
                        .reply_tx_ids(vec![TxIdAndSize(tx.id.clone(), tx.wire_size)])
                        .await?;
                    *stage = Stage::BodyRequest;
                } else if blocking {
                    bail!("unexpected blocking request for transaction IDs");
                } else {
                    client.reply_tx_ids(Vec::new()).await?;
                }
            }
            Request::Txs(ids) => {
                ensure!(
                    *stage == Stage::BodyRequest && ids == std::slice::from_ref(&tx.id),
                    "peer requested an unexpected transaction"
                );
                client.reply_txs(vec![tx.body.clone()]).await?;
                *stage = Stage::Acknowledgement;
            }
        }
    }
}

fn submit(args: &Args, tx: &Transaction) -> Result<()> {
    // This runtime only runs the peer's tasks. Pallas has no public mux join
    // handle, so notify the submitter when the final peer task has exited.
    let idle = Arc::new(Notify::new());
    let notify_idle = Arc::clone(&idle);
    let runtime = Builder::new_current_thread()
        .enable_all()
        .on_thread_park(move || {
            if Handle::current().metrics().num_alive_tasks() == 0 {
                notify_idle.notify_one();
            }
        })
        .build()?;
    runtime.block_on(async {
        let mut stage = Stage::Handshake;
        let deadline = Duration::from_secs(args.timeout_secs.get());
        tokio::time::timeout(deadline, async {
            offer(args, tx, &mut stage).await?;
            stage = Stage::Drain;
            // Dropping the peer at the end of offer tells Pallas to drain the mux.
            let metrics = Handle::current().metrics();
            while metrics.num_alive_tasks() != 0 {
                idle.notified().await;
            }
            Ok::<(), anyhow::Error>(())
        })
        .await
        .with_context(|| format!("{}: timed out while {}", args.peer, stage.description()))?
        .with_context(|| format!("{} while {}", args.peer, stage.description()))
    })
}

fn main() -> Result<()> {
    let args = Args::parse();
    let file = fs::File::open(&args.tx_file)
        .with_context(|| format!("opening {}", args.tx_file.display()))?;
    let envelope: TextEnvelope = serde_json::from_reader(file).with_context(|| {
        format!(
            "reading the transaction envelope in {}",
            args.tx_file.display()
        )
    })?;
    let cbor = hex::decode(envelope.cbor_hex).context("decoding cborHex")?;
    let tx = Transaction::from_cbor(envelope.era, cbor)
        .with_context(|| format!("reading the {:?} transaction", envelope.era))?;
    submit(&args, &tx)?;
    println!(
        "{}",
        json!({"tx_id": hex::encode(&tx.id.1), "status": "acknowledged"})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use pallas_network::facades::PeerServer;
    use pallas_network::miniprotocols::txsubmission::Reply;
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn matches_consensus_conway_wire_encoding() -> Result<()> {
        // The GenTx and GenTxId goldens for CardanoNodeToNodeVersion2.
        let tx = Transaction::from_cbor(Era::Conway, hex::decode("84a300d901028001800200a0f5f6")?)?;
        assert_eq!(
            hex::encode(minicbor::to_vec(&tx.id)?),
            "820658203da9a3b38dce0e87ca4a88f3328caac7a970cf9ac40424cde2b675768d11f11b"
        );
        assert_eq!(
            hex::encode(minicbor::to_vec(&tx.body)?),
            "8206d8184e84a300d901028001800200a0f5f6"
        );
        assert_eq!(tx.wire_size, 19);
        Ok(())
    }

    #[test]
    fn matches_consensus_dijkstra_wire_encoding() -> Result<()> {
        // The GenTx and GenTxId goldens for CardanoNodeToNodeVersion2.
        for hex_cbor in [
            "83a300d901028001800200a0f6",   // mempool
            "84a300d901028001800200a0f5f6", // legacy
            "84a300d901028001800200a0f6f5", // top-level block format
            "9804a300d901028001800200a0f6f4",
        ] {
            let tx = Transaction::from_cbor(Era::Dijkstra, hex::decode(hex_cbor)?)?;
            assert_eq!(
                hex::encode(minicbor::to_vec(&tx.id)?),
                "820758203da9a3b38dce0e87ca4a88f3328caac7a970cf9ac40424cde2b675768d11f11b"
            );
            assert_eq!(
                hex::encode(minicbor::to_vec(&tx.body)?),
                "8207d8184d83a300d901028001800200a0f6"
            );
            assert_eq!(tx.wire_size, 18);
        }
        Ok(())
    }

    #[test]
    fn validates_the_standalone_format_for_the_envelope_era() -> Result<()> {
        assert!(Transaction::from_cbor(Era::Conway, hex::decode("84a0a0f5f6")?).is_ok());
        assert!(Transaction::from_cbor(Era::Conway, hex::decode("84a0a0f4f6")?).is_ok());
        assert!(Transaction::from_cbor(Era::Conway, hex::decode("83a0a0f6")?).is_err());
        assert!(Transaction::from_cbor(Era::Conway, hex::decode("84a0a0f6f5")?).is_err());
        assert!(Transaction::from_cbor(Era::Dijkstra, hex::decode("84a0a0f4f6")?).is_err());
        assert!(Transaction::from_cbor(Era::Dijkstra, hex::decode("84a0a0f6f6")?).is_err());
        assert!(Transaction::from_cbor(Era::Dijkstra, hex::decode("83a0a0f6f6")?).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn sends_done_after_a_blocking_acknowledgement() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let deadline = Duration::from_secs(5);
        let args = Args {
            peer: listener.local_addr()?.to_string(),
            network_magic: 42,
            tx_file: PathBuf::new(),
            timeout_secs: NonZeroU64::new(deadline.as_secs()).unwrap(),
        };
        let tx = Transaction::from_cbor(Era::Conway, hex::decode("84a0a0f5f6")?)?;
        let id = tx.id.clone();
        let submitter = tokio::task::spawn_blocking(move || submit(&args, &tx));

        tokio::time::timeout(deadline, async {
            let mut peer = PeerServer::accept_with_timeout(&listener, 42, deadline).await?;
            let server = peer.txsubmission();
            server.wait_for_init().await?;
            server.acknowledge_and_request_tx_ids(true, 0, 1).await?;
            assert!(matches!(
                server.receive_next_reply().await?,
                Reply::TxIds(_)
            ));
            server.request_txs(vec![id]).await?;
            assert!(matches!(server.receive_next_reply().await?, Reply::Txs(_)));
            server.acknowledge_and_request_tx_ids(true, 1, 1).await?;
            assert!(matches!(server.receive_next_reply().await?, Reply::Done));
            submitter.await??;
            peer.abort().await;
            Ok(())
        })
        .await?
    }
}
