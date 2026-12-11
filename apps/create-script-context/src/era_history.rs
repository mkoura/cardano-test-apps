use anyhow::{Context, Result};
use pallas_codec::minicbor::{Decode, Decoder, data::Type, decode::Error};
use pallas_primitives::BigInt;

const PICOS_PER_MILLISECOND: u128 = 1_000_000_000;

pub struct EraHistory(Vec<EraSummary>);

struct EraSummary {
    start: Bound,
    end_slot: Option<u64>,
    slot_length_ms: u64,
}

struct Bound {
    relative_time_ps: u128,
    slot: u64,
}

impl EraHistory {
    pub fn posix_time(&self, slot: u64, system_start_ms: u64) -> Result<u64> {
        let era = self
            .0
            .iter()
            .find(|era| era.start.slot <= slot && era.end_slot.is_none_or(|end| slot < end))
            .with_context(|| format!("slot {slot} is outside the era history horizon"))?;
        let elapsed_ms = u128::from(slot - era.start.slot) * u128::from(era.slot_length_ms);
        let start_ms = era.start.relative_time_ps / PICOS_PER_MILLISECOND;
        let time_ms = elapsed_ms
            .checked_add(start_ms + u128::from(system_start_ms))
            .context("POSIX time overflow")?;
        u64::try_from(time_ms).context("POSIX time exceeds u64")
    }
}

impl<'b> Decode<'b, ()> for EraHistory {
    fn decode(decoder: &mut Decoder<'b>, _ctx: &mut ()) -> Result<Self, Error> {
        let eras = decoder.array_iter().and_then(|eras| eras.collect())?;
        Ok(Self(eras))
    }
}

impl<'b> Decode<'b, ()> for EraSummary {
    fn decode(decoder: &mut Decoder<'b>, _ctx: &mut ()) -> Result<Self, Error> {
        if decoder.array()? != Some(3) {
            return Err(Error::message("invalid era summary"));
        }
        let start = decode_bound(decoder)?;
        let end_slot = if decoder.datatype()? == Type::Null {
            decoder.null()?;
            None
        } else {
            Some(decode_bound(decoder)?.slot)
        };
        // Era parameters start with epoch size and slot length. Later fields
        // describe the safe zone, genesis window, and optional Peras settings.
        let slot_length_ms = match decoder.array()? {
            Some(len @ (4 | 5)) => {
                decoder.skip()?;
                let slot_length_ms = decoder.u64()?;
                for _ in 2..len {
                    decoder.skip()?;
                }
                slot_length_ms
            }
            _ => return Err(Error::message("invalid era parameters")),
        };
        if slot_length_ms == 0 {
            return Err(Error::message("era slot length must be positive"));
        }
        Ok(Self {
            start,
            end_slot,
            slot_length_ms,
        })
    }
}

fn decode_bound(decoder: &mut Decoder<'_>) -> Result<Bound, Error> {
    // Peras-capable nodes can include a fourth field, the next Peras round.
    let Some(len @ (3 | 4)) = decoder.array()? else {
        return Err(Error::message("invalid era bound"));
    };
    let relative_time_ps = match decoder.decode::<BigInt>()? {
        BigInt::Int(value) => u128::try_from(i128::from(value)).ok(),
        BigInt::BigUInt(bytes) => {
            let bytes: Vec<u8> = bytes.into();
            if bytes.len() > 16 {
                None
            } else {
                let mut padded = [0; 16];
                padded[16 - bytes.len()..].copy_from_slice(&bytes);
                Some(u128::from_be_bytes(padded))
            }
        }
        BigInt::BigNInt(_) => None,
    }
    .ok_or_else(|| Error::message("invalid era bound time"))?;
    let slot = decoder.u64()?;
    for _ in 2..len {
        decoder.skip()?;
    }
    Ok(Bound {
        relative_time_ps,
        slot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_slots_across_an_era_boundary() -> Result<()> {
        // Two eras, with different slot lengths and bound encodings. The second
        // era starts at slot 2, 40 ms after genesis, and has a horizon at slot 5.
        let cbor = hex::decode(
            concat!(
                "9f",
                "83 83000000 831b00000009502f90000200 840014f600",
                "83 841b00000009502f9000020000 8400050000 850018c8f60000",
                "ff"
            )
            .replace(' ', ""),
        )?;
        let history: EraHistory = crate::decode_cbor(&cbor)?;
        assert_eq!(history.posix_time(1, 1000)?, 1020);
        assert_eq!(history.posix_time(2, 1000)?, 1040);
        assert_eq!(history.posix_time(4, 1000)?, 1440);
        assert!(history.posix_time(5, 1000).is_err());
        Ok(())
    }

    #[test]
    fn reads_relative_times_larger_than_u64_picoseconds() -> Result<()> {
        let cbor = hex::decode("818383c2490100000000000000000100f684001903e8f600")?;
        let history: EraHistory = crate::decode_cbor(&cbor)?;
        assert_eq!(history.posix_time(1, 1000)?, 18_446_745_073);
        Ok(())
    }
}
