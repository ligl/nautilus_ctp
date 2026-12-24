//! Native Trader bootstrap and authenticated session identity.

use std::{sync::{Arc, atomic::AtomicU64}, time::Duration};

use anyhow::{Context, Result, ensure};
use ctp2rs::v1alpha1::*;
use jiff::civil::Date;
use nautilus_common::live::dst::time;
use nautilus_core::UnixNanos;

use super::{Event, TraderSession, callback::Callbacks, query::{TraderEvents, TraderRequests}};
use super::super::{
    callback::callback_queue,
    native::{NativeFront, NativeFrontSlot, keep_sdk_loaded, sdk_path},
    protocol::{check_send, put, user_login},
};
use crate::{common::credential::CtpCredentials, config::{CtpFrontConfig, CtpTraderConfig}};

pub(super) const AUTHENTICATE_ID: i32 = 1;
pub(super) const LOGIN_ID: i32 = 2;

pub(super) struct AuthenticationReply {
    pub(super) broker_id: String,
    pub(super) user_id: String,
    pub(super) app_id: String,
}

impl AuthenticationReply {
    pub(super) fn validate(&self, config: &CtpTraderConfig) -> Result<()> {
        let auth = config
            .authentication
            .as_ref()
            .context("CTP authentication was not requested")?;
        ensure!(
            self.broker_id == config.credentials.broker_id
                && self.user_id == config.credentials.user_id
                && self.app_id == auth.app_id
                && !self.broker_id.is_empty()
                && !self.user_id.is_empty()
                && !self.app_id.is_empty(),
            "CTP Trader authentication identity mismatch"
        );
        Ok(())
    }
}

pub(super) struct TraderLogin {
    pub(super) broker_id: String,
    pub(super) user_id: String,
    pub(super) trading_day: String,
    pub(super) front_id: i32,
    pub(super) session_id: i32,
    pub(super) max_order_ref: String,
}

impl TraderLogin {
    pub(super) fn validate(&self, credentials: &CtpCredentials) -> Result<()> {
        ensure!(
            self.broker_id == credentials.broker_id && self.user_id == credentials.user_id
                && !self.broker_id.is_empty() && !self.user_id.is_empty(),
            "CTP Trader login identity mismatch"
        );
        ensure!(
            self.trading_day.len() == 8
                && self.trading_day.bytes().all(|b| b.is_ascii_digit())
                && Date::strptime("%Y%m%d", &self.trading_day).is_ok(),
            "Invalid CTP Trader login TradingDay"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TraderSessionPurpose {
    InstrumentQuery,
    InstrumentDiscovery,
    Execution,
}

impl TraderSession {
    fn open(front: &CtpFrontConfig, slot: &NativeFrontSlot,
            purpose: TraderSessionPurpose, capacity: usize) -> Result<Self> {
        let address = front.single_address()?;
        let flow = tempfile::Builder::new()
            .prefix("nautilus-ctp-td-")
            .tempdir()?;
        let path = sdk_path(&front.library)?;
        let (sender, events) = callback_queue(capacity);
        let private_revision = Arc::new(AtomicU64::new(0));
        let session_valid = sender.validity();
        let quiet = sender.openctp_quiet();
        let callbacks: Box<dyn TraderSpi> = Box::new(Callbacks {
            events: sender,
            private_revision: Arc::clone(&private_revision),
            discovery: purpose == TraderSessionPurpose::InstrumentDiscovery,
        });
        let lease = slot.acquire()?;
        let api = std::panic::catch_unwind(|| {
            TraderApiBuilder::new()
                .with_dynlib(&path)
                .flow_path(format!("{}/", flow.path().display()))
                .production_mode(front.production_mode)
                .build()
        })
        .map_err(|_| {
            anyhow::anyhow!(
                "Could not initialize CTP Trader SDK from {}",
                path.display()
            )
        })?
        .map_err(anyhow::Error::msg)?;
        ensure!(
            !api.api_ptr.is_null(),
            "CTP Trader API constructor returned null"
        );
        let mut api = NativeFront::new(api, callbacks, flow, quiet, TraderApi::release, lease);
        api.initialize(|api, spi| {
            keep_sdk_loaded(path, api.dynlib.take());
            api.register_spi(std::ptr::from_mut(spi));
            api.register_front(address);
            // Both pinned SDK headers document that omitting these calls
            // disables the corresponding unsolicited stream. Instrument
            // discovery uses request/response only, not execution streams.
            if purpose == TraderSessionPurpose::Execution {
                let quick = THOST_TE_RESUME_TYPE::THOST_TERT_QUICK;
                #[cfg(feature = "openctp")]
                api.subscribe_private_topic(quick);
                #[cfg(feature = "ctp")]
                api.subscribe_private_topic(quick, 1);
                api.subscribe_public_topic(quick);
            }
            api.init();
        })?;
        Ok(Self {
            api,
            events: TraderEvents::new(events),
            requests: TraderRequests::new(),
            login: None,
            account_binding: None,
            bound_at: UnixNanos::default(),
            command_revision: Arc::new(AtomicU64::new(0)),
            order_refs: None,
            private_revision,
            session_valid,
        })
    }

    pub(crate) async fn connect(
        config: &CtpTraderConfig,
        timeout: Duration,
        slot: &NativeFrontSlot,
    ) -> Result<Self> {
        Self::connect_for(config, timeout, slot, TraderSessionPurpose::Execution, 128).await
    }

    pub(super) async fn connect_for(
        config: &CtpTraderConfig,
        timeout: Duration,
        slot: &NativeFrontSlot,
        purpose: TraderSessionPurpose,
        capacity: usize,
    ) -> Result<Self> {
        let mut session = Self::open(&config.front, slot, purpose, capacity)?;
        let result = time::timeout(timeout, session.login(config))
            .await
            .context("CTP Trader login timed out")
            .and_then(|login| login);
        if let Err(error) = result {
            session
                .close()
                .await
                .with_context(|| format!("CTP Trader bootstrap failed: {error:#}"))?;
            return Err(error);
        }
        Ok(session)
    }

    async fn login(&mut self, config: &CtpTraderConfig) -> Result<()> {
        let credentials = &config.credentials;
        while !matches!(self.next(0).await?, Event::Connected) {}
        ensure!(
            self.session_valid.is_connecting(),
            "CTP Trader front changed before login"
        );

        if let Some(auth) = &config.authentication {
            let mut request = CThostFtdcReqAuthenticateField::default();
            put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
            put(&mut request.UserID, &credentials.user_id, "UserID")?;
            put(&mut request.AppID, &auth.app_id, "AppID")?;
            put(
                &mut request.AuthCode,
                auth.auth_code.expose_secret(),
                "AuthCode",
            )?;
            let code = self.api.req_authenticate(&mut request, AUTHENTICATE_ID);
            request.AuthCode.fill(0);
            check_send(code, "Trader authentication")?;
            loop {
                if let Event::Authentication(response, row) = self.next(AUTHENTICATE_ID).await?
                    && response.request_id == AUTHENTICATE_ID
                {
                    response.check("Trader authentication")?;
                    if let Some(row) = &row {
                        row.validate(config)?;
                    }
                    if response.last {
                        row.context("CTP Trader authentication omitted its result")?;
                        break;
                    }
                }
            }
        }

        ensure!(
            self.session_valid.is_connecting(),
            "CTP Trader front changed before login"
        );
        let mut login = user_login(credentials)?;
        let code = self.api.req_user_login(&mut login, LOGIN_ID);
        login.Password.fill(0);
        check_send(code, "Trader login")?;
        loop {
            if let Event::Login(response, row) = self.next(LOGIN_ID).await?
                && response.request_id == LOGIN_ID
            {
                response.check("Trader login")?;
                if let Some(row) = &row {
                    row.validate(credentials)?;
                }
                if response.last {
                    let login = row.context("CTP Trader login omitted its result")?;
                    self.session_valid.confirm_login()?;
                    self.login = Some(login);
                    break;
                }
            }
        }
        Ok(())
    }
}
