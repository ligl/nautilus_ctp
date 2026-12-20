use std::{cell::RefCell, rc::Rc, sync::Arc};

use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use nautilus_common::{
    clock::Clock,
    live::runner::try_get_data_event_sender,
    live::runtime::get_runtime,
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
use nautilus_live::task::TaskGroup;
use nautilus_model::{
    data::{BarType, CustomData},
    enums::BarAggregation,
    identifiers::ClientId,
};
use tokio::sync::Semaphore;

use crate::{
    exchange::ctp_venue,
    market_data::{CtpBar, CtpBarHistory},
};

use super::history_source::{BarHistoryQuery, BarHistorySource};

pub(super) struct LiveHistory {
    source: Arc<dyn BarHistorySource>,
    slots: Arc<Semaphore>,
    workers: Arc<Semaphore>,
}

impl LiveHistory {
    pub(super) fn new(source: Arc<dyn BarHistorySource>) -> Self {
        Self {
            source,
            slots: Arc::new(Semaphore::new(64)),
            workers: Arc::new(Semaphore::new(4)),
        }
    }

    pub(super) fn request(
        &self,
        tasks: &TaskGroup,
        client_id: ClientId,
        now: UnixNanos,
        request: RequestBars,
        validate: impl FnOnce(BarType) -> Result<()>,
    ) -> Result<()> {
        let request_id = request.request_id;
        let sender = try_get_data_event_sender()
            .filter(|sender| !sender.is_closed())
            .context("Nautilus data event runner is unavailable")?;
        let admit = || -> Result<()> {
            let prepared = SourceRequest::new(request, client_id, now, validate)?;
            let slot = self
                .slots
                .clone()
                .try_acquire_owned()
                .context("CTP history request queue is full")?;
            let cancelled = tasks.cancellation_token();
            let delivery = sender.clone();
            let source = self.source.clone();
            let workers = self.workers.clone();
            tasks.spawn(async move {
                let read = async {
                    let Ok(worker) = workers.acquire_owned().await else {
                        return failed(request_id, "CTP history workers are unavailable");
                    };
                    // Retain both permits until the blocking read actually
                    // finishes, including reads that outlive cancellation.
                    get_runtime().spawn_blocking(move || {
                        let (_slot, _worker) = (slot, worker);
                        prepared.execute(source.as_ref())
                    }).await.unwrap_or_else(|error| failed(request_id, error))
                };
                let event = tokio::select! {
                    biased;
                    () = cancelled.cancelled() => failed(request_id, "CTP history stopped before delivery"),
                    event = read => event,
                };
                if delivery.send(event).is_err() {
                    log::debug!("CTP history receiver closed for {request_id}");
                }
            })?;
            Ok(())
        };
        if let Err(error) = admit() {
            sender
                .send(failed(request_id, format!("{error:#}")))
                .map_err(|_| anyhow::anyhow!("Nautilus data event receiver closed"))?;
        }
        Ok(())
    }
}

pub(super) fn request_replay_source(
    source: &dyn BarHistorySource,
    client_id: ClientId,
    now: UnixNanos,
    request: RequestBars,
    replay: &ReplayResponses,
    validate: impl FnOnce(BarType) -> Result<()>,
) -> Result<()> {
    let request_id = request.request_id;
    let event = match SourceRequest::new(request, client_id, now, validate) {
        Ok(prepared) => prepared.execute(source),
        Err(error) => failed(request_id, format!("{error:#}")),
    };
    replay.enqueue(now, event)
}

struct SourceRequest {
    query: BarHistoryQuery,
    request: RequestBars,
    client_id: ClientId,
    now: UnixNanos,
}

impl SourceRequest {
    fn new(
        request: RequestBars,
        client_id: ClientId,
        now: UnixNanos,
        validate: impl FnOnce(BarType) -> Result<()>,
    ) -> Result<Self> {
        let bar_type = request.single_bar_type()?;
        super::bars::period(bar_type, bar_type.instrument_id())?;
        validate(bar_type)?;
        let start = timestamp(request.start)?;
        let available_at = request.ts_init.min(now);
        let end = timestamp(request.end)?.unwrap_or(available_at);
        ensure!(
            start.is_some() || request.limit.is_some(),
            "Specify a history start or record limit"
        );
        ensure!(
            start.is_none_or(|start| start <= end) && end <= available_at,
            "Invalid visible CTP history range"
        );
        Ok(Self {
            query: BarHistoryQuery {
                bar_type,
                start,
                end,
                limit: request.limit,
                available_at,
            },
            request,
            client_id,
            now,
        })
    }

    fn execute(self, source: &dyn BarHistorySource) -> DataEvent {
        let request_id = self.request.request_id;
        match self.response(source) {
            Ok(event) => event,
            Err(error) => failed(request_id, format!("{error:#}")),
        }
    }

    fn response(self, source: &dyn BarHistorySource) -> Result<DataEvent> {
        let result = source.bars(self.query)?;
        let query = self.query;
        ensure!(
            query
                .limit
                .is_none_or(|limit| result.bars.len() <= limit.get())
                && result
                    .bars
                    .windows(2)
                    .all(|pair| pair[0].ts_event < pair[1].ts_event)
                && result.bars.iter().all(|bar| bar.bar_type == query.bar_type
                    && query.start.is_none_or(|start| start <= bar.ts_event)
                    && bar.ts_event <= query.end
                    && bar.ts_event <= bar.ts_init
                    && bar.ts_init <= query.available_at),
            "CTP history source returned rows outside the requested series or bounds",
        );
        let has_data = !result.bars.is_empty();
        let request_id = self.request.request_id;
        // The request selects Bar window labels. Core trims the response
        // using ts_init, so retain a selected close published after its label.
        let response_end = timestamp(self.request.end)?.map(|end| {
            result
                .bars
                .iter()
                .map(|bar| bar.ts_init)
                .max()
                .map_or(end, |last| end.max(last))
        });
        let response = DataResponse::Bars(BarsResponse::new(
            request_id,
            self.client_id,
            query.bar_type,
            result.bars,
            query.start,
            response_end,
            self.now,
            self.request.params,
        ));
        Ok(match result.incomplete {
            Some(reason) => DataEvent::RequestFailed(DataRequestFailed {
                request_id,
                reason,
                response: has_data.then_some(response),
            }),
            None => DataEvent::Response(response),
        })
    }
}

fn failed(request_id: UUID4, reason: impl std::fmt::Display) -> DataEvent {
    DataEvent::RequestFailed(DataRequestFailed {
        request_id,
        reason: reason.to_string(),
        response: None,
    })
}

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
        Err(error) => failed(request_id, format!("{error:#}")),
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
            let request_id = match event {
                DataEvent::Response(response) => *response.correlation_id(),
                DataEvent::RequestFailed(failure) if failure.response.is_some() => {
                    failure.request_id
                }
                _ => continue,
            };
            *event = failed(request_id, "CTP replay stopped before history delivery");
        }
    }
}
