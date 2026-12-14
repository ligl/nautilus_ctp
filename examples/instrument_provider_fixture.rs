//! Exercises the public provider against the controlled Trader SDK fixture only.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(not(any(feature = "openctp", feature = "ctp")))]
fn main() {
    panic!("Select a CTP SDK family");
}

#[cfg(any(feature = "openctp", feature = "ctp"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    nautilus_common::logging::headers::register_allocator_mimalloc();
    use std::{cell::RefCell, future::{Future, poll_fn}, rc::Rc, task::Poll, time::Duration};
    use anyhow::{Context, ensure};
    use nautilus_common::{clock::VirtualClock, providers::InstrumentProvider};
    use nautilus_ctp::{config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig},
        provider::CtpInstrumentProvider};
    use nautilus_model::{identifiers::InstrumentId, instruments::InstrumentAny, types::Quantity};
    use nautilus_ctp::instruments::CtpOrderQuantityLimits;

    let library = std::env::args_os().nth(1).context("Missing controlled fixture library")?;
    let mut provider = CtpInstrumentProvider::new(CtpTraderConfig {
        front: CtpFrontConfig {
            library: library.into(), addresses: vec!["tcp://127.0.0.1:1".into()],
            production_mode: false,
        },
        credentials: CtpCredentials {
            broker_id: "0000".into(), user_id: "fixture".into(), password: "fixture".into(),
        },
        authentication: None,
    }, Duration::from_secs(4), Rc::new(RefCell::new(VirtualClock::new())))?;
    let rb: InstrumentId = "rb2701-XSGE.CTP".parse()?;
    let hc: InstrumentId = "hc2701-XSGE.CTP".parse()?;
    let bad: InstrumentId = "bad2701-XSGE.CTP".parse()?;
    let silent: InstrumentId = "silent2701-XSGE.CTP".parse()?;
    let cancel: InstrumentId = "cancel2701-XSGE.CTP".parse()?;

    provider.load(&rb, None).await?;
    ensure!(provider.store().count() == 1 && provider.store().contains(&rb));
    let Some(InstrumentAny::FuturesContract(contract)) = provider.store().find(&rb) else {
        anyhow::bail!("Missing fixture futures definition");
    };
    let limits = CtpOrderQuantityLimits::from_contract(contract)?.context("Missing native quantity evidence")?;
    ensure!(limits.min_limit_order_volume == Some(1)
        && limits.max_limit_order_volume == Some(100)
        && limits.max_market_order_volume == Some(50)
        && contract.min_quantity == Some(Quantity::from(1))
        && contract.max_quantity.is_none(), "Incorrect native type-specific bounds");
    println!("PROVIDER initial loaded");
    if std::env::args().any(|arg| arg == "--discovery") {
        provider.load_all(None).await?;
        let expected: Vec<_> = (0..512).map(|i| format!("zza{:02}{:02}-XSGE.CTP", i / 12, 1 + i % 12).parse::<InstrumentId>())
            .collect::<Result<_, _>>()?;
        ensure!(provider.store().is_initialized() && provider.store().count() == 512
            && !provider.store().contains(&rb)
            && expected.iter().all(|id| provider.store().contains(id)));
        for id in &expected {
            let Some(InstrumentAny::FuturesContract(contract)) = provider.store().find(id) else {
                anyhow::bail!("Missing discovery futures definition");
            };
            let limits = CtpOrderQuantityLimits::from_contract(contract)?
                .context("Missing discovery native quantity evidence")?;
            ensure!(limits.max_limit_order_volume == Some(200)
                && limits.max_market_order_volume == Some(200)
                && contract.max_quantity.is_none(),
                "Native type bounds must not become unproven generic constraints");
        }
        println!("PROVIDER discovery loaded");
        for (marker, diagnostic) in [
            ("duplicate", "Duplicate CTP instrument query ID"),
            ("error", "instrument discovery error 42"),
            ("overflow", "overflowed"),
            ("empty", "no supported futures"),
        ] {
            let error = provider.load_all(None).await.unwrap_err();
            ensure!(format!("{error:#}").contains(diagnostic), "{error:#}");
            provider.wait_idle().await?;
            ensure!(provider.store().is_initialized() && provider.store().count() == 512
                && expected.iter().all(|id| provider.store().contains(id)));
            println!("PROVIDER discovery {marker} rollback");
        }
        return Ok(());
    }
    let error = provider.load_ids(&[hc, bad], None).await.unwrap_err();
    ensure!(format!("{error:#}").contains("Invalid contract metadata"), "{error:#}");
    ensure!(provider.store().count() == 1 && provider.store().contains(&rb));
    println!("PROVIDER batch rollback");
    let error = provider.load(&silent, None).await.unwrap_err();
    ensure!(format!("{error:#}").contains("instrument query timed out"), "{error:#}");
    ensure!(provider.store().count() == 1 && provider.store().contains(&rb));
    provider.wait_idle().await?;
    println!("PROVIDER timeout rollback");

    // The controller sends SIGUSR1 only after the fixture witnesses the
    // submitted cancel query. There is no guessed cancellation delay.
    let mut signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1())?;
    let mut loading = Box::pin(provider.load(&cancel, None));
    tokio::select! {
        result = &mut loading => anyhow::bail!("Cancelled query completed unexpectedly: {result:?}"),
        received = signal.recv() => ensure!(received.is_some(), "Missing cancellation signal"),
    }
    drop(loading);
    ensure!(provider.store().count() == 1 && provider.store().contains(&rb));
    println!("PROVIDER cancelled rollback");
    let ids = [hc];
    let mut retry = Box::pin(provider.load_ids(&ids, None));
    ensure!(poll_fn(|cx| Poll::Ready(retry.as_mut().poll(cx).is_pending())).await,
            "Retry must wait for blocked native Release");
    println!("PROVIDER retry pending");
    retry.await?;
    ensure!(provider.store().count() == 2 && provider.store().contains(&rb)
        && provider.store().contains(&hc) && !provider.store().is_initialized());
    provider.wait_idle().await?;
    println!("PROVIDER retry loaded");
    Ok(())
}
