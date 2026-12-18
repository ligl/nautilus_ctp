use std::{cell::RefCell, rc::Rc, sync::Arc};

use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use nautilus_common::{
    clock::Clock,
    live::runner::try_get_data_event_sender,
    messages::{
        DataEvent,
        data::{
            BarsResponse, CustomDataResponse, DataRequestFailed, DataResponse, RequestBars,
            RequestCustomData,
        },
    },
    msgbus::{self, switchboard::MessagingSwitchboard},
    timer::TimeEventCallback,
};
use nautilus_core::{UUID4, UnixNanos, datetime::try_datetime_to_unix_nanos};
use nautilus_model::{
    data::{BarType, CustomData},
    enums::BarAggregation,
    identifiers::ClientId,
};

use crate::{
    exchange::ctp_venue,
    market_data::{CtpBar, CtpBarHistory},
};

pub(super) fn request_bars(
    history: Option<&CtpBarHistory>,
    client_id: ClientId,
    now: UnixNanos,
    request: RequestBars,
    replay: Option<&ReplayResponses>,
    validate: impl FnOnce(BarType) -> Result<()>,
) -> Result<()> {
    respond(request.request_id, now, replay, || {
        let kind = request.single_bar_type()?;
        validate_period(kind)?;
        validate(kind)?;
        let history = history.context("No approved local CTP Bar history configured")?;
        let start = timestamp(request.start)?;
        let end = timestamp(request.end)?;
        let data = history.bars(kind, start, end.unwrap_or(now), request.limit, now)?;
        Ok(DataResponse::Bars(BarsResponse::new(
            request.request_id,
            client_id,
            kind,
            data,
            start,
            end,
            now,
            request.params,
        )))
    })
}

pub(super) fn request_data(
    history: Option<&CtpBarHistory>,
    client_id: ClientId,
    now: UnixNanos,
    request: RequestCustomData,
    replay: Option<&ReplayResponses>,
    validate: impl FnOnce(BarType) -> Result<()>,
) -> Result<()> {
    respond(request.request_id, now, replay, || {
        let kind = CtpBar::parse_data_type(&request.data_type)?;
        validate_period(kind)?;
        validate(kind)?;
        let history = history.context("No approved local CTP Bar history configured")?;
        let start = timestamp(request.start)?;
        let end = timestamp(request.end)?;
        let data: Vec<_> = history
            .ctp_bars(kind, start, end.unwrap_or(now), request.limit, now)?
            .into_iter()
            .map(|bar| CustomData::new(Arc::new(bar), request.data_type.clone()))
            .collect();
        Ok(DataResponse::Data(CustomDataResponse::new(
            request.request_id,
            client_id,
            Some(ctp_venue()),
            request.data_type,
            data,
            start,
            end,
            now,
            request.params,
        )))
    })
}

fn validate_period(kind: BarType) -> Result<()> {
    let spec = kind.spec();
    ensure!(
        spec.step.get() == 1
            && matches!(
                spec.aggregation,
                BarAggregation::Minute | BarAggregation::Day
            ),
        "Approved CTP history supports 1m and 1d windows"
    );
    super::bars::period(kind, kind.instrument_id())?;
    Ok(())
}

fn timestamp(value: Option<Timestamp>) -> Result<Option<UnixNanos>> {
    value
        .map(try_datetime_to_unix_nanos)
        .transpose()
        .map_err(Into::into)
}

fn respond(
    request_id: UUID4,
    now: UnixNanos,
    replay: Option<&ReplayResponses>,
    prepare: impl FnOnce() -> Result<DataResponse>,
) -> Result<()> {
    let event = match prepare() {
        Ok(response) => DataEvent::Response(response),
        Err(error) => DataEvent::RequestFailed(DataRequestFailed {
            request_id,
            reason: format!("{error:#}"),
            response: None,
        }),
    };
    if let Some(sender) = try_get_data_event_sender().filter(|sender| !sender.is_closed()) {
        return sender
            .send(event)
            .map_err(|_| anyhow::anyhow!("Nautilus data event receiver closed"));
    }
    replay
        .context("Nautilus data event runner is unavailable")?
        .enqueue(now, event)
}

/// BacktestEngine drains the virtual clock after releasing its request
/// dispatch borrow. One alert per client owns the current FIFO reply batch.
pub(super) struct ReplayResponses {
    clock: Rc<RefCell<dyn Clock>>,
    timer: String,
    pending: Rc<RefCell<Vec<DataEvent>>>,
}

impl ReplayResponses {
    pub(super) fn new(client_id: ClientId, clock: Rc<RefCell<dyn Clock>>) -> Self {
        Self {
            clock,
            timer: format!("CTP-HISTORY-{client_id}"),
            pending: Rc::new(RefCell::new(Vec::new())),
        }
    }

    fn enqueue(&self, now: UnixNanos, event: DataEvent) -> Result<()> {
        let mut pending = self.pending.borrow_mut();
        if pending.is_empty() {
            let batch = self.pending.clone();
            let callback = TimeEventCallback::RustLocal(Rc::new(move |_| {
                let events = std::mem::take(&mut *batch.borrow_mut());
                for event in events {
                    match event {
                        DataEvent::Response(response) => msgbus::send_data_response(
                            MessagingSwitchboard::data_engine_response(),
                            response,
                        ),
                        DataEvent::RequestFailed(failure) => {
                            msgbus::send_any(MessagingSwitchboard::data_engine_process(), &failure)
                        }
                        _ => unreachable!("history reply queue only contains responses"),
                    }
                }
            }));
            self.clock.borrow_mut().set_time_alert_ns(
                &self.timer,
                now,
                Some(callback),
                Some(false),
            )?;
        }
        pending.push(event);
        Ok(())
    }

    pub(super) fn interrupt(&self) {
        for event in &mut *self.pending.borrow_mut() {
            if let DataEvent::Response(response) = event {
                *event = DataEvent::RequestFailed(DataRequestFailed {
                    request_id: *response.correlation_id(),
                    reason: "CTP replay stopped before history delivery".into(),
                    response: None,
                });
            }
        }
    }
}
