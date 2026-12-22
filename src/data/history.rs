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
use nautilus_core::{Params, UUID4, UnixNanos, datetime::try_datetime_to_unix_nanos};
use nautilus_live::task::TaskGroup;
use nautilus_model::{
    data::{BarType, CustomData, DataType},
    identifiers::ClientId,
};
use tokio::sync::Semaphore;

use crate::{exchange::ctp_venue, market_data::CtpBar};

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
        request: StoreRequest,
        validate: impl FnOnce(BarType) -> Result<()>,
    ) -> Result<()> {
        let request_id = request.id();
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
    request: StoreRequest,
    replay: &ReplayResponses,
    validate: impl FnOnce(BarType) -> Result<()>,
) -> Result<()> {
    let request_id = request.id();
    let event = match SourceRequest::new(request, client_id, now, validate) {
        Ok(prepared) => prepared.execute(source),
        Err(error) => failed(request_id, format!("{error:#}")),
    };
    replay.enqueue(now, event)
}

pub(super) enum StoreRequest {
    Standard(RequestBars),
    Extended(RequestCustomData),
}

impl StoreRequest {
    fn id(&self) -> UUID4 {
        match self {
            Self::Standard(request) => request.request_id,
            Self::Extended(request) => request.request_id,
        }
    }
}

struct SourceRequest {
    query: BarHistoryQuery,
    request_id: UUID4,
    data_type: Option<DataType>,
    requested_end: Option<UnixNanos>,
    params: Option<Params>,
    client_id: ClientId,
    now: UnixNanos,
}

impl SourceRequest {
    fn new(
        request: StoreRequest,
        client_id: ClientId,
        now: UnixNanos,
        validate: impl FnOnce(BarType) -> Result<()>,
    ) -> Result<Self> {
        let request_id = request.id();
        let (bar_type, data_type, start, end, limit, ts_init, params) = match request {
            StoreRequest::Standard(request) => (
                request.single_bar_type()?,
                None,
                request.start,
                request.end,
                request.limit,
                request.ts_init,
                request.params,
            ),
            StoreRequest::Extended(request) => (
                CtpBar::parse_data_type(&request.data_type)?,
                Some(request.data_type),
                request.start,
                request.end,
                request.limit,
                request.ts_init,
                request.params,
            ),
        };
        super::bars::period(bar_type, bar_type.instrument_id())?;
        validate(bar_type)?;
        let start = timestamp(start)?;
        let requested_end = timestamp(end)?;
        let available_at = ts_init.min(now);
        let end = requested_end.unwrap_or(available_at);
        ensure!(
            start.is_some() || limit.is_some(),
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
                limit,
                available_at,
            },
            request_id,
            data_type,
            requested_end,
            params,
            client_id,
            now,
        })
    }

    fn execute(self, source: &dyn BarHistorySource) -> DataEvent {
        let request_id = self.request_id;
        self.response(source)
            .unwrap_or_else(|error| failed(request_id, format!("{error:#}")))
    }

    fn response(self, source: &dyn BarHistorySource) -> Result<DataEvent> {
        let (response, incomplete, has_data) = if let Some(data_type) = &self.data_type {
            let result = source.ctp_bars(self.query)?;
            let end = self.response_end(
                result
                    .bars
                    .iter()
                    .map(|bar| (bar.bar_type, bar.ts_event, bar.ts_init)),
            )?;
            let has_data = !result.bars.is_empty();
            let rows = result
                .bars
                .into_iter()
                .map(|bar| CustomData::new(Arc::new(bar), data_type.clone()))
                .collect::<Vec<_>>();
            (
                DataResponse::Data(CustomDataResponse::new(
                    self.request_id,
                    self.client_id,
                    Some(ctp_venue()),
                    data_type.clone(),
                    rows,
                    self.query.start,
                    end,
                    self.now,
                    self.params,
                )),
                result.incomplete,
                has_data,
            )
        } else {
            let result = source.bars(self.query)?;
            let end = self.response_end(
                result
                    .bars
                    .iter()
                    .map(|bar| (bar.bar_type, bar.ts_event, bar.ts_init)),
            )?;
            let has_data = !result.bars.is_empty();
            (
                DataResponse::Bars(BarsResponse::new(
                    self.request_id,
                    self.client_id,
                    self.query.bar_type,
                    result.bars,
                    self.query.start,
                    end,
                    self.now,
                    self.params,
                )),
                result.incomplete,
                has_data,
            )
        };
        Ok(match incomplete {
            Some(reason) => DataEvent::RequestFailed(DataRequestFailed {
                request_id: self.request_id,
                reason,
                response: has_data.then_some(response),
            }),
            None => DataEvent::Response(response),
        })
    }

    fn response_end(
        &self,
        rows: impl Iterator<Item = (BarType, UnixNanos, UnixNanos)>,
    ) -> Result<Option<UnixNanos>> {
        let mut previous = None;
        let mut last_receipt = UnixNanos::default();
        let mut count = 0;
        for (kind, event, init) in rows {
            ensure!(
                kind == self.query.bar_type
                    && previous.is_none_or(|previous| previous < event)
                    && self.query.start.is_none_or(|start| start <= event)
                    && event <= self.query.end
                    && event <= init
                    && init <= self.query.available_at,
                "CTP history source returned rows outside the requested series or bounds"
            );
            previous = Some(event);
            last_receipt = last_receipt.max(init);
            count += 1;
        }
        ensure!(
            self.query.limit.is_none_or(|limit| count <= limit.get()),
            "CTP history source exceeded the requested limit"
        );
        // Core trims response rows by ts_init. Keep delayed closes already selected by ts_event.
        Ok(self.requested_end.map(|end| end.max(last_receipt)))
    }
}

fn failed(request_id: UUID4, reason: impl std::fmt::Display) -> DataEvent {
    DataEvent::RequestFailed(DataRequestFailed {
        request_id,
        reason: reason.to_string(),
        response: None,
    })
}

fn timestamp(value: Option<Timestamp>) -> Result<Option<UnixNanos>> {
    value
        .map(try_datetime_to_unix_nanos)
        .transpose()
        .map_err(Into::into)
}

pub(super) fn missing_store(
    request_id: UUID4,
    replay: Option<&ReplayResponses>,
    now: UnixNanos,
) -> Result<()> {
    let event = failed(request_id, "CTP store history is not configured");
    if let Some(replay) = replay {
        return replay.enqueue(now, event);
    }
    try_get_data_event_sender()
        .filter(|sender| !sender.is_closed())
        .context("Nautilus data event runner is unavailable")?
        .send(event)
        .map_err(|_| anyhow::anyhow!("Nautilus data event receiver closed"))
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
