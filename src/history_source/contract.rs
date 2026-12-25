//! Contract facts shared by historical requests, live warmup and research.

use anyhow::{Context, Result, bail, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    identifiers::InstrumentId,
    instruments::{FuturesContract, Instrument, InstrumentAny},
};

/// Compares the facts which determine contract identity, window planning and
/// exact market data representation. Different observations may legitimately
/// have different order limits, margin requirements or other metadata.
pub fn same_market_contract(left: &FuturesContract, right: &FuturesContract) -> bool {
    left.id == right.id
        && left.raw_symbol == right.raw_symbol
        && left.exchange == right.exchange
        && left.asset_class == right.asset_class
        && left.underlying == right.underlying
        && left.activation_ns == right.activation_ns
        && left.expiration_ns == right.expiration_ns
        && left.currency == right.currency
        && left.price_precision == right.price_precision
        && left.price_increment.raw() == right.price_increment.raw()
        && left.price_increment.precision == right.price_increment.precision
        && left.size_precision == right.size_precision
        && left.size_increment.raw() == right.size_increment.raw()
        && left.size_increment.precision == right.size_increment.precision
        && left.multiplier.raw() == right.multiplier.raw()
        && left.multiplier.precision == right.multiplier.precision
        && left.lot_size.raw() == right.lot_size.raw()
        && left.lot_size.precision == right.lot_size.precision
        && left.tick_scheme == right.tick_scheme
}

/// Selects the latest contract definition visible at the host planning time.
/// The caller owns the Catalog query and calendar; this function never queries
/// a source or treats the last historical Bar label as the planning cutoff.
pub fn select_visible_contract(
    definitions: Vec<InstrumentAny>,
    instrument_id: InstrumentId,
    planned_at: UnixNanos,
) -> Result<FuturesContract> {
    let mut matching = Vec::new();
    for definition in definitions {
        if definition.id() != instrument_id || definition.ts_init() > planned_at {
            continue;
        }
        let InstrumentAny::FuturesContract(contract) = definition else {
            bail!("Unexpected recorded CTP instrument type for {instrument_id}");
        };
        matching.push(contract);
    }
    matching.sort_unstable_by_key(|contract| contract.ts_init);

    // FuturesContract equality is identity-only. At the same availability
    // time, all serializable facts (including non-market metadata) must agree.
    for pair in matching.windows(2) {
        if pair[0].ts_init == pair[1].ts_init {
            ensure!(
                serde_json::to_value(&pair[0])? == serde_json::to_value(&pair[1])?,
                "Ambiguous CTP contract definitions at the same availability time: {instrument_id}"
            );
        }
    }

    let latest = matching
        .pop()
        .with_context(|| format!("Missing visible recorded CTP contract {instrument_id}"))?;
    ensure!(
        matching
            .iter()
            .all(|earlier| same_market_contract(earlier, &latest)),
        "Conflicting recorded CTP contract definitions: {instrument_id}"
    );
    Ok(latest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nautilus_model::{
        enums::AssetClass,
        identifiers::Symbol,
        types::{Currency, Price, Quantity},
    };

    fn contract(at: u64) -> FuturesContract {
        FuturesContract::builder()
            .instrument_id(InstrumentId::from("rb2701-XSGE.CTP"))
            .raw_symbol(Symbol::from("rb2701"))
            .asset_class(AssetClass::Commodity)
            .exchange("XSGE".into())
            .underlying("RB".into())
            .activation_ns(0_u64.into())
            .expiration_ns(100_u64.into())
            .currency(Currency::CNY())
            .price_precision(0)
            .price_increment(Price::from("1"))
            .multiplier(Quantity::from(10))
            .lot_size(Quantity::from(1))
            .ts_event(at.into())
            .ts_init(at.into())
            .build()
            .unwrap()
    }

    #[test]
    fn latest_visible_version_ignores_future_and_permits_non_market_changes() {
        let first = contract(10);
        let mut latest = contract(20);
        latest.margin_init = "0.15".parse().unwrap();
        latest.max_quantity = Some(Quantity::from("100"));
        let mut future = contract(21);
        future.multiplier = Quantity::from("20");
        let selected = select_visible_contract(
            vec![
                future.into(),
                latest.clone().into(),
                first.clone().into(),
                latest.clone().into(),
            ],
            first.id,
            20_u64.into(),
        )
        .unwrap();
        assert_eq!(selected.ts_init, UnixNanos::from(20_u64));
        assert_eq!(selected.margin_init, latest.margin_init);
        assert_eq!(selected.max_quantity, latest.max_quantity);
        assert!(same_market_contract(&first, &selected));
        assert!(same_market_contract(&selected, &first));
    }

    #[test]
    fn conflicting_same_time_versions_are_rejected_even_if_market_facts_match() {
        let first = contract(10);
        let mut conflicting = first.clone();
        conflicting.ts_event = 9_u64.into();
        assert!(same_market_contract(&first, &conflicting));
        let error = select_visible_contract(
            vec![first.clone().into(), conflicting.into()],
            first.id,
            10_u64.into(),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Ambiguous CTP contract definitions")
        );
    }

    #[test]
    fn market_fact_changes_are_rejected_in_visible_versions() {
        let first = contract(10);
        let latest = contract(20);
        for conflict in [
            FuturesContract {
                raw_symbol: Symbol::from("rb2702"),
                ..latest.clone()
            },
            FuturesContract {
                exchange: None,
                ..latest.clone()
            },
            FuturesContract {
                asset_class: AssetClass::Index,
                ..latest.clone()
            },
            FuturesContract {
                underlying: "HC".into(),
                ..latest.clone()
            },
            FuturesContract {
                activation_ns: 1_u64.into(),
                ..latest.clone()
            },
            FuturesContract {
                expiration_ns: 101_u64.into(),
                ..latest.clone()
            },
            FuturesContract {
                currency: Currency::USD(),
                ..latest.clone()
            },
            FuturesContract {
                price_precision: 1,
                ..latest.clone()
            },
            FuturesContract {
                price_increment: Price::from("2"),
                ..latest.clone()
            },
            FuturesContract {
                price_increment: Price::from("1.0"),
                ..latest.clone()
            },
            FuturesContract {
                size_precision: 1,
                ..latest.clone()
            },
            FuturesContract {
                size_increment: Quantity::from("2"),
                ..latest.clone()
            },
            FuturesContract {
                size_increment: Quantity::from("1.0"),
                ..latest.clone()
            },
            FuturesContract {
                multiplier: Quantity::from("20"),
                ..latest.clone()
            },
            FuturesContract {
                multiplier: Quantity::from("10.0"),
                ..latest.clone()
            },
            FuturesContract {
                lot_size: Quantity::from("2"),
                ..latest.clone()
            },
            FuturesContract {
                lot_size: Quantity::from("1.0"),
                ..latest.clone()
            },
            FuturesContract {
                tick_scheme: Some("different".into()),
                ..latest.clone()
            },
        ] {
            assert!(!same_market_contract(&first, &conflict));
            assert!(!same_market_contract(&conflict, &first));
            let error = select_visible_contract(
                vec![first.clone().into(), conflict.into()],
                first.id,
                20_u64.into(),
            )
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("Conflicting recorded CTP contract definitions")
            );
        }
        let wrong = FuturesContract {
            id: InstrumentId::from("hc2701-XSGE.CTP"),
            ..latest
        };
        assert!(!same_market_contract(&first, &wrong));
        assert!(select_visible_contract(vec![wrong.into()], first.id, 20_u64.into()).is_err());
    }

    #[test]
    fn missing_visible_contract_is_rejected() {
        let future = contract(21);
        assert!(select_visible_contract(vec![], future.id, 20_u64.into()).is_err());
        assert!(
            select_visible_contract(vec![future.clone().into()], future.id, 20_u64.into()).is_err()
        );
    }
}
