//! Scoped execution of owned emit work on the unused part of a worker budget.

use std::any::Any;
use std::collections::VecDeque;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Arc, Condvar, Mutex};

type Panic = Box<dyn Any + Send + 'static>;
type Job = Box<dyn FnOnce(&mut Option<crate::Printer>) + Send + 'static>;

#[derive(Clone, Copy, Debug, Default)]
pub struct PrintPoolPeak {
    pub units: usize,
    pub charged_bytes: usize,
    pub submitted: usize,
    pub workers: usize,
}

#[derive(Default)]
struct Usage {
    units: usize,
    charged_bytes: usize,
    peak: PrintPoolPeak,
}

#[derive(Default)]
struct QueueState {
    jobs: VecDeque<Job>,
    closed: bool,
    retired: u64,
}

#[derive(Default)]
struct WorkQueue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

struct Credits {
    queue: Arc<WorkQueue>,
    usage: Mutex<Usage>,
    available: Condvar,
    units: usize,
    bytes: usize,
}

/// Acquired before a producer retains its next input, and retained through
/// printing, cleanup and delivery of the result to the owner.
#[derive(Clone)]
pub(crate) struct PrintCredit(Arc<CreditState>);

struct CreditState {
    credits: Arc<Credits>,
}

pub(crate) struct PrintCharge {
    credit: PrintCredit,
    bytes: usize,
}

impl Drop for PrintCharge {
    fn drop(&mut self) {
        let mut usage = self.credit.0.credits.usage.lock().expect("emit credits");
        usage.charged_bytes -= self.bytes;
    }
}

impl PrintCredit {
    /// Inputs release their byte charge after cleanup. Their unit credit
    /// still covers result delivery and any waiting output text.
    pub(crate) fn try_charge(&self, bytes: usize) -> Option<PrintCharge> {
        let mut usage = self.0.credits.usage.lock().expect("emit credits");
        let total = usage.charged_bytes.checked_add(bytes)?;
        if total > self.0.credits.bytes {
            return None;
        }
        usage.charged_bytes = total;
        usage.peak.charged_bytes = usage.peak.charged_bytes.max(total);
        Some(PrintCharge {
            credit: self.clone(),
            bytes,
        })
    }
}

impl Drop for CreditState {
    fn drop(&mut self) {
        let mut usage = self.credits.usage.lock().expect("emit credits");
        usage.units -= 1;
        self.credits.available.notify_all();
        drop(usage);
        // Results were allocated by a print worker and can be freed here
        // by the owner. Wake idle workers so their allocator can collect
        // those remote frees before more output accumulates.
        let mut queue = self.credits.queue.state.lock().expect("emit queue");
        queue.retired = queue.retired.wrapping_add(1);
        self.credits.queue.ready.notify_all();
    }
}

pub(crate) struct PendingPrint<T> {
    result: mpsc::Receiver<(Result<T, Panic>, PrintCredit)>,
    ready: Option<(Result<T, Panic>, PrintCredit)>,
}

impl<T> PendingPrint<T> {
    pub(crate) fn is_ready(&mut self) -> bool {
        if self.ready.is_none() {
            match self.result.try_recv() {
                Ok(result) => self.ready = Some(result),
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(mpsc::TryRecvError::Disconnected) => panic!("emit worker returned no result"),
            }
        }
        true
    }

    pub(crate) fn finish(mut self) -> (T, PrintCredit) {
        let (result, credit) = self
            .ready
            .take()
            .unwrap_or_else(|| self.result.recv().expect("emit worker returned a result"));
        match result {
            Ok(result) => (result, credit),
            Err(panic) => resume_unwind(panic),
        }
    }
}

#[derive(Default)]
struct Workers {
    handles: Vec<std::thread::JoinHandle<()>>,
    refused: bool,
}

pub struct EmitPrintPool {
    queue: Arc<WorkQueue>,
    credits: Arc<Credits>,
    workers: Mutex<Workers>,
    /// Workers no owner uses: the budget's unused part, plus one for every
    /// owner that has finished its own work ([`Self::release_owner`]).
    spare: std::sync::atomic::AtomicUsize,
    reserved: std::sync::atomic::AtomicUsize,
    active: Arc<std::sync::atomic::AtomicUsize>,
    owners: usize,
    print_limit: usize,
    start_failure: Arc<Mutex<Option<Panic>>>,
}

impl EmitPrintPool {
    /// Small plans keep two printer heaps; larger plans can use three.
    /// Call before submissions, when the program's emit plan is fixed.
    pub fn set_planned_units(&mut self, units: usize) {
        self.print_limit = units.div_ceil(128).clamp(2, 3);
    }

    /// Existing source preparation reserves its share until it completes.
    pub fn set_reserved_workers(&self, count: usize) {
        self.reserved
            .store(count, std::sync::atomic::Ordering::Release);
    }

    /// An owner that has finished its own work gives its worker to the
    /// prints: a later submission may start one more print worker (within
    /// the print limit). The fast preset's checkers take every worker while
    /// they check, so its pool starts with no spare worker and grows so.
    pub fn release_owner(&self) {
        self.spare.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    /// How many print workers the pool may run now.
    fn worker_limit(&self) -> usize {
        use std::sync::atomic::Ordering;
        self.spare
            .load(Ordering::Acquire)
            .saturating_sub(self.reserved.load(Ordering::Acquire))
            .min(self.owners * 2)
            .min(self.print_limit)
    }

    /// Whether a unit prepared now would find a print worker free: fewer
    /// jobs are in flight than the pool may run workers. An owner whose unit
    /// would only wait in the queue (every worker busy, or none allowed yet)
    /// prints it itself, without preparing the owned print.
    pub(crate) fn has_room(&self) -> bool {
        self.active.load(std::sync::atomic::Ordering::Acquire) < self.worker_limit()
    }

    fn start_workers(&self) -> bool {
        use std::sync::atomic::Ordering;
        let mut workers = self.workers.lock().expect("emit workers");
        let limit = self.worker_limit().min(self.active.load(Ordering::Acquire));
        while workers.handles.len() < limit && !workers.refused {
            let queue = Arc::clone(&self.queue);
            let failure = Arc::clone(&self.start_failure);
            match std::thread::Builder::new()
                .name("tsc-rs-worker".to_owned())
                .stack_size(tsc_program::WORKER_STACK_BYTES)
                .spawn(move || {
                    if let Err(panic) = catch_unwind(tsc_program::run_thread_start_hook) {
                        *failure.lock().expect("worker start failure") = Some(panic);
                    }
                    let mut printer = None;
                    let mut collected = None;
                    loop {
                        let mut state = queue.state.lock().expect("emit queue");
                        let job = loop {
                            if let Some(job) = state.jobs.pop_front() {
                                break Some(job);
                            }
                            if state.closed {
                                break None;
                            }
                            if collected != Some(state.retired) {
                                let retired = state.retired;
                                drop(state);
                                if let Err(panic) = catch_unwind(tsc_program::run_worker_idle_hook)
                                {
                                    failure
                                        .lock()
                                        .expect("worker idle failure")
                                        .get_or_insert(panic);
                                }
                                collected = Some(retired);
                                state = queue.state.lock().expect("emit queue");
                            } else {
                                state = queue.ready.wait(state).expect("emit queue");
                            }
                        };
                        drop(state);
                        match job {
                            Some(job) => {
                                job(&mut printer);
                                collected = None;
                            }
                            None => break,
                        }
                    }
                }) {
                Ok(handle) => workers.handles.push(handle),
                Err(_) => workers.refused = true,
            }
        }
        self.credits
            .usage
            .lock()
            .expect("emit credits")
            .peak
            .workers = workers.handles.len();
        !workers.handles.is_empty()
    }

    pub(crate) fn acquire(&self) -> PrintCredit {
        let mut usage = self.credits.usage.lock().expect("emit credits");
        while usage.units == self.credits.units {
            usage = self.credits.available.wait(usage).expect("emit credits");
        }
        usage.units += 1;
        usage.peak.units = usage.peak.units.max(usage.units);
        PrintCredit(Arc::new(CreditState {
            credits: Arc::clone(&self.credits),
        }))
    }

    pub(crate) fn submit<T: Send + 'static>(
        &self,
        credit: PrintCredit,
        work: impl FnOnce(&mut Option<crate::Printer>) -> T + Send + 'static,
    ) -> PendingPrint<T> {
        self.credits
            .usage
            .lock()
            .expect("emit credits")
            .peak
            .submitted += 1;
        let (sender, result) = mpsc::sync_channel(1);
        let active = Arc::clone(&self.active);
        active.fetch_add(1, std::sync::atomic::Ordering::Release);
        let job: Job = Box::new(move |printer: &mut Option<crate::Printer>| {
            let output = catch_unwind(AssertUnwindSafe(|| work(printer)));
            if output.is_err() {
                *printer = None;
            }
            active.fetch_sub(1, std::sync::atomic::Ordering::Release);
            // A canceled owner still releases the result and its credit here.
            let _ = sender.send((output, credit));
        });
        if self.start_workers() {
            let mut queue = self.queue.state.lock().expect("emit queue");
            assert!(!queue.closed, "emit pool is open");
            // The producer acquired a unit credit before retaining this input.
            queue.jobs.push_back(job);
            self.queue.ready.notify_one();
        } else {
            // A refused thread leaves this exact work on its owner.
            job(&mut None);
        }
        PendingPrint {
            result,
            ready: None,
        }
    }

    pub fn peak(&self) -> PrintPoolPeak {
        self.credits.usage.lock().expect("emit credits").peak
    }
}

impl Drop for EmitPrintPool {
    fn drop(&mut self) {
        {
            let mut queue = self.queue.state.lock().expect("emit queue");
            queue.closed = true;
            self.queue.ready.notify_all();
        }
        let handles = std::mem::take(&mut self.workers.lock().expect("emit workers").handles);
        let mut failure = None;
        for handle in handles {
            if let Err(panic) = handle.join() {
                failure.get_or_insert(panic);
            }
        }
        failure = failure.or_else(|| {
            self.start_failure
                .lock()
                .expect("worker start failure")
                .take()
        });
        if !std::thread::panicking() {
            if let Some(panic) = failure {
                resume_unwind(panic);
            }
        }
    }
}

impl EmitPrintPool {
    /// A pool for `owners` within a budget of `workers`; a one-worker budget
    /// has none. When the owners take every worker, the pool starts without
    /// a spare one: its submissions run on their owner until an owner
    /// releases its worker ([`Self::release_owner`]).
    pub fn for_budget(workers: usize, owners: usize, byte_limit: usize) -> Option<Self> {
        if workers < 2 || owners == 0 {
            return None;
        }
        let spare = workers.saturating_sub(owners);
        let capacity = workers + owners;
        let queue = Arc::new(WorkQueue::default());
        let pool = Self {
            queue: Arc::clone(&queue),
            credits: Arc::new(Credits {
                queue,
                usage: Mutex::new(Usage::default()),
                available: Condvar::new(),
                units: capacity,
                bytes: byte_limit,
            }),
            workers: Mutex::new(Workers::default()),
            spare: std::sync::atomic::AtomicUsize::new(spare),
            reserved: std::sync::atomic::AtomicUsize::new(0),
            active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            owners,
            print_limit: 3,
            start_failure: Arc::new(Mutex::new(None)),
        };
        Some(pool)
    }
}

#[cfg(test)]
fn with_print_pool<T>(
    workers: usize,
    owners: usize,
    byte_limit: usize,
    operation: impl FnOnce(Option<&EmitPrintPool>) -> T,
) -> T {
    let pool = EmitPrintPool::for_budget(workers, owners, byte_limit);
    operation(pool.as_ref())
}

#[cfg(test)]
#[path = "../tests/unit/print_pool.rs"]
mod tests;
