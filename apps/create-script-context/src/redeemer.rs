use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use pallas_addresses::{Address, ShelleyAddress, ShelleyDelegationPart, ShelleyPaymentPart};
use pallas_codec::utils::{KeyValuePairs, MaybeIndefArray};
use pallas_primitives::{
    BigInt, Constr, Hash, PlutusData, StakeCredential,
    conway::{
        Certificate, DatumOption, RedeemerTag, Redeemers, TransactionInput, TransactionOutput, Tx,
    },
};
use pallas_traverse::{ComputeHash, OriginalHash};

use crate::era_history::EraHistory;

type Utxos<'a> = BTreeMap<TransactionInput, TransactionOutput<'a>>;

pub fn from_transaction(
    tx: &Tx<'_>,
    utxos: &Utxos<'_>,
    history: &EraHistory,
    system_start_ms: u64,
    payment_output_index: Option<usize>,
) -> Result<PlutusData> {
    let body = &tx.transaction_body;
    let witnesses = &tx.transaction_witness_set;
    ensure!(
        body.reference_inputs.is_none()
            && body.voting_procedures.is_none()
            && body.proposal_procedures.is_none()
            && body.treasury_value.is_none()
            && body.donation.is_none(),
        "the transaction uses fields unsupported by Plutus V1"
    );

    let mut inputs: Vec<_> = body.inputs.iter().collect();
    inputs.sort_unstable();
    let resolved = inputs
        .iter()
        .map(|&input| {
            let output = utxos.get(input).with_context(|| {
                format!("missing UTxO {}#{}", input.transaction_id, input.index)
            })?;
            Ok(constr(0, [out_ref(input), tx_out(output)?]))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut outputs = body
        .outputs
        .iter()
        .map(tx_out)
        .collect::<Result<Vec<_>>>()?;
    if let Some(index) = payment_output_index {
        ensure!(
            index < outputs.len(),
            "payment output index {index} is out of range"
        );
        // The spending validator uses the final redeemer output as the stable
        // payment and checks it is present in the context. Change can vary.
        outputs[index..].rotate_left(1);
    }
    let mint = body
        .mint
        .as_ref()
        .into_iter()
        .flat_map(|mint| assets(mint, |amount| i64::from(amount).into()));
    let low = body
        .validity_interval_start
        .map(|slot| history.posix_time(slot, system_start_ms))
        .transpose()?;
    let high = body
        .ttl
        .map(|slot| history.posix_time(slot, system_start_ms))
        .transpose()?;
    let mut datums: Vec<_> = witnesses
        .plutus_data
        .iter()
        .flat_map(|datums| datums.iter().map(|datum| (datum.original_hash(), datum)))
        .collect();
    datums.sort_unstable_by_key(|(hash, _)| *hash);
    let certificates = body
        .certificates
        .iter()
        .flat_map(|certs| certs.iter())
        .map(certificate)
        .collect::<Result<Vec<_>>>()?;
    let mut signers: Vec<_> = body
        .required_signers
        .iter()
        .flat_map(|signers| signers.iter())
        .collect();
    signers.sort_unstable();

    let (purpose, script_hash) = script_purpose(tx, &inputs, utxos)?;
    ensure!(
        witnesses.plutus_v1_script.iter().any(|scripts| scripts
            .iter()
            .any(|script| script.compute_hash() == script_hash)),
        "no Plutus V1 witness for script {script_hash}"
    );

    // PV1CustomRedeemer's field order is part of the on-chain test script's ABI.
    Ok(constr(
        0,
        [
            list(outputs),
            list(resolved),
            value(0, mint),
            validity_range(low, high),
            value(body.fee, []),
            list(
                datums
                    .into_iter()
                    .map(|(hash, datum)| constr(0, [bytes(hash), (**datum).clone()])),
            ),
            list(certificates),
            list(signers.into_iter().map(bytes)),
            just(purpose),
        ],
    ))
}

pub fn dummy() -> PlutusData {
    constr(
        0,
        [
            list([]),
            list([]),
            value(0, []),
            validity_range(Some(42), None),
            value(0, []),
            list([]),
            list([]),
            list([]),
            constr(1, []),
        ],
    )
}

fn script_purpose(
    tx: &Tx<'_>,
    inputs: &[&TransactionInput],
    utxos: &Utxos<'_>,
) -> Result<(PlutusData, Hash<28>)> {
    let redeemers = tx
        .transaction_witness_set
        .redeemer
        .as_deref()
        .context("transaction has no redeemer")?;
    let (tag, index) = match redeemers {
        Redeemers::List(redeemers) if redeemers.len() == 1 => {
            (redeemers[0].tag, redeemers[0].index)
        }
        Redeemers::Map(redeemers) if redeemers.len() == 1 => {
            let (key, _) = redeemers.first_key_value().context("missing redeemer")?;
            (key.tag, key.index)
        }
        _ => bail!("expected exactly one redeemer"),
    };
    match tag {
        RedeemerTag::Spend => {
            let input = inputs
                .get(index as usize)
                .context("invalid spending redeemer index")?;
            let output = utxos.get(*input).context("missing spending input")?;
            let address = payment_address(output)?;
            let ShelleyPaymentPart::Script(hash) = address.payment() else {
                bail!("spending redeemer refers to an input without a script credential");
            };
            Ok((constr(1, [out_ref(input)]), *hash))
        }
        RedeemerTag::Mint => {
            let policy = tx
                .transaction_body
                .mint
                .as_ref()
                .and_then(|mint| mint.keys().nth(index as usize))
                .context("invalid minting redeemer index")?;
            Ok((constr(0, [bytes(policy)]), *policy))
        }
        _ => bail!("only spending and minting redeemers are supported"),
    }
}

fn tx_out(output: &TransactionOutput<'_>) -> Result<PlutusData> {
    use pallas_primitives::{alonzo, conway};

    let (value, datum_hash) = match output {
        TransactionOutput::Legacy(output) => {
            let value = match &output.amount {
                alonzo::Value::Coin(coin) => value(*coin, []),
                alonzo::Value::Multiasset(coin, tokens) => {
                    value(*coin, assets(tokens, |amount| (*amount).into()))
                }
            };
            (value, output.datum_hash)
        }
        TransactionOutput::PostAlonzo(output) => {
            ensure!(
                output.script_ref.is_none(),
                "reference scripts are unsupported by Plutus V1"
            );
            let datum_hash = match output.datum_option.as_deref() {
                None => None,
                Some(DatumOption::Hash(hash)) => Some(*hash),
                Some(DatumOption::Data(_)) => bail!("inline datums are unsupported by Plutus V1"),
            };
            let value = match &output.value {
                conway::Value::Coin(coin) => value(*coin, []),
                conway::Value::Multiasset(coin, tokens) => {
                    value(*coin, assets(tokens, |amount| u64::from(amount).into()))
                }
            };
            (value, datum_hash)
        }
    };
    let address = payment_address(output)?;
    let payment = match address.payment() {
        ShelleyPaymentPart::Key(hash) => constr(0, [bytes(hash)]),
        ShelleyPaymentPart::Script(hash) => constr(1, [bytes(hash)]),
    };
    let stake = match address.delegation() {
        ShelleyDelegationPart::Key(hash) => {
            just(staking_hash(&StakeCredential::AddrKeyhash(*hash)))
        }
        ShelleyDelegationPart::Script(hash) => {
            just(staking_hash(&StakeCredential::ScriptHash(*hash)))
        }
        ShelleyDelegationPart::Pointer(pointer) => just(constr(
            1,
            [
                integer(pointer.slot()),
                integer(pointer.tx_idx()),
                integer(pointer.cert_idx()),
            ],
        )),
        ShelleyDelegationPart::Null => constr(1, []),
    };
    let datum = datum_hash.map_or_else(|| constr(1, []), |hash| just(bytes(hash)));
    Ok(constr(0, [constr(0, [payment, stake]), value, datum]))
}

fn payment_address(output: &TransactionOutput<'_>) -> Result<ShelleyAddress> {
    let address = match output {
        TransactionOutput::Legacy(output) => &output.address,
        TransactionOutput::PostAlonzo(output) => &output.address,
    };
    match Address::from_bytes(address).context("invalid output address")? {
        Address::Shelley(address) => Ok(address),
        _ => bail!("expected a Shelley payment address"),
    }
}

fn certificate(cert: &Certificate) -> Result<PlutusData> {
    Ok(match cert {
        Certificate::StakeRegistration(credential) | Certificate::Reg(credential, _) => {
            constr(0, [staking_hash(credential)])
        }
        Certificate::StakeDeregistration(credential) | Certificate::UnReg(credential, _) => {
            constr(1, [staking_hash(credential)])
        }
        Certificate::StakeDelegation(credential, pool) => {
            constr(2, [staking_hash(credential), bytes(pool)])
        }
        Certificate::PoolRegistration {
            operator,
            vrf_keyhash,
            ..
        } => constr(3, [bytes(operator), bytes(vrf_keyhash)]),
        Certificate::PoolRetirement(pool, epoch) => constr(4, [bytes(pool), integer(*epoch)]),
        _ => bail!("certificate unsupported by Plutus V1: {cert:?}"),
    })
}

fn staking_hash(credential: &StakeCredential) -> PlutusData {
    let credential = match credential {
        StakeCredential::AddrKeyhash(hash) => constr(0, [bytes(hash)]),
        StakeCredential::ScriptHash(hash) => constr(1, [bytes(hash)]),
    };
    constr(0, [credential])
}

fn validity_range(low: Option<u64>, high: Option<u64>) -> PlutusData {
    let lower = low.map_or_else(|| constr(0, []), |time| constr(1, [integer(time)]));
    let upper = high.map_or_else(|| constr(2, []), |time| constr(1, [integer(time)]));
    constr(
        0,
        [
            constr(0, [lower, constr(1, [])]),
            constr(0, [upper, constr(u64::from(high.is_none()), [])]),
        ],
    )
}

fn out_ref(input: &TransactionInput) -> PlutusData {
    constr(
        0,
        [
            constr(0, [bytes(input.transaction_id)]),
            integer(input.index),
        ],
    )
}

fn assets<Q>(
    assets: &pallas_primitives::conway::Multiasset<Q>,
    quantity: fn(&Q) -> i128,
) -> impl Iterator<Item = (PlutusData, PlutusData)> {
    assets.iter().map(move |(policy, tokens)| {
        let tokens = tokens
            .iter()
            .map(|(name, amount)| (bytes(name.as_slice()), integer(quantity(amount))));
        (bytes(policy), map(tokens))
    })
}

fn value(lovelace: u64, assets: impl IntoIterator<Item = (PlutusData, PlutusData)>) -> PlutusData {
    let ada = (bytes([]), map([(bytes([]), integer(lovelace))]));
    map(std::iter::once(ada).chain(assets))
}

fn just(data: PlutusData) -> PlutusData {
    constr(0, [data])
}

// All constructors in the custom redeemer use indices 0 through 6.
fn constr(index: u64, fields: impl IntoIterator<Item = PlutusData>) -> PlutusData {
    PlutusData::Constr(Constr {
        tag: 121 + index,
        any_constructor: None,
        fields: MaybeIndefArray::Def(fields.into_iter().collect()),
    })
}

fn list(items: impl IntoIterator<Item = PlutusData>) -> PlutusData {
    PlutusData::Array(MaybeIndefArray::Def(items.into_iter().collect()))
}

fn map(items: impl IntoIterator<Item = (PlutusData, PlutusData)>) -> PlutusData {
    PlutusData::Map(KeyValuePairs::Def(items.into_iter().collect()))
}

fn bytes(value: impl AsRef<[u8]>) -> PlutusData {
    PlutusData::BoundedBytes(value.as_ref().to_vec().into())
}

fn integer(value: impl Into<i128>) -> PlutusData {
    // All values passed here are u64 or i64.
    PlutusData::BigInt(BigInt::Int(value.into().try_into().expect("CBOR integer")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pallas_primitives::ToCanonicalJson;
    use serde_json::{Value, json};

    #[test]
    fn conway_registration_projects_to_v1_staking_hash() -> Result<()> {
        let key = Hash::new([0xab; 28]);
        let encoded = certificate(&Certificate::Reg(
            StakeCredential::AddrKeyhash(key),
            2_000_000,
        ))?;
        let json: Value = serde_json::from_str(&encoded.to_json_string())?;
        assert_eq!(
            json,
            json!({"constructor": 0, "fields": [
                {"constructor": 0, "fields": [
                    {"constructor": 0, "fields": [{"bytes": "ab".repeat(28)}]}
                ]}
            ]})
        );
        Ok(())
    }
}
