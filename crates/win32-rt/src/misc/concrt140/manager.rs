//! ConcRT resource managers, topology and custom scheduler interfaces.
//!
//! Interface order and lifetimes follow MSVC 14.16 concrtrm.h. The Win64
//! VC10 retail IResourceManager has no topology enumeration entries. Its
//! fourth slot is the retail CreateNodeTopology debug hook. VC11 and
//! subsequent releases insert GetAvailableNodeCount and GetFirstNode.
//!
//! Managers own immutable snapshots of the runtime's one processor group.
//! Each scheduler proxy retains its manager and provides virtual processors
//! through IScheduler::AddVirtualProcessors. No guest function runs under
//! STATE. Objects crossing the ABI carry only an interface and visible
//! counters. Their host bookkeeping is never recovered from guest memory.

use super::{
    next_id, resources, PolicyContainer, SchedulerPolicy, NEXT_VIRTUAL_PROCESSOR_ID,
    POLICY_CONTEXT_STACK_SIZE, POLICY_MAX_CONCURRENCY, POLICY_MIN_CONCURRENCY,
    POLICY_SCHEDULER_KIND, POLICY_TARGET_OVERSUBSCRIPTION,
};
use crate::misc::msvcp140::rtti::Table;
use crate::ucrt::cxx::{
    throw_bad_alloc, throw_concurrency_failure, throw_std_failure, ConcurrencyFailure, StdFailure,
};
use crate::Ptr;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::CStr;
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard};
use std::thread::ThreadId;

mod dispatch;
mod notifications;

const VERSION_1: u32 = 0x1_0000;

static MANAGER_10: Table<4, 2> = Table::new(
    &raw const MANAGER_10,
    [
        b".?AVResourceManager@details@Concurrency@@",
        b".?AUIResourceManager@Concurrency@@",
    ],
    [
        Ptr(reference as *const ()),
        Ptr(release as *const ()),
        Ptr(register as *const ()),
        Ptr(create_node_topology as *const ()),
    ],
);
static MANAGER: Table<6, 2> = Table::new(
    &raw const MANAGER,
    [
        b".?AVResourceManager@details@Concurrency@@",
        b".?AUIResourceManager@Concurrency@@",
    ],
    [
        Ptr(reference as *const ()),
        Ptr(release as *const ()),
        Ptr(register as *const ()),
        Ptr(node_count as *const ()),
        Ptr(first_node as *const ()),
        Ptr(create_node_topology as *const ()),
    ],
);
static NODE: Table<5, 2> = Table::new(
    &raw const NODE,
    [
        b".?AUTopologyObject@GlobalNode@details@Concurrency@@",
        b".?AUITopologyNode@Concurrency@@",
    ],
    [
        Ptr(next_node as *const ()),
        Ptr(node_id as *const ()),
        Ptr(node_id as *const ()),
        Ptr(core_count as *const ()),
        Ptr(first_core as *const ()),
    ],
);
static CORE: Table<2, 2> = Table::new(
    &raw const CORE,
    [
        b".?AUTopologyObject@GlobalCore@details@Concurrency@@",
        b".?AUITopologyExecutionResource@Concurrency@@",
    ],
    [Ptr(next_core as *const ()), Ptr(core_id as *const ())],
);
static SCHEDULER: Table<6, 2> = Table::new(
    &raw const SCHEDULER,
    [
        b".?AVSchedulerProxy@details@Concurrency@@",
        b".?AUISchedulerProxy@Concurrency@@",
    ],
    [
        Ptr(request_initial as *const ()),
        Ptr(shutdown as *const ()),
        Ptr(dispatch::bind_context as *const ()),
        Ptr(dispatch::unbind_context as *const ()),
        Ptr(subscribe as *const ()),
        Ptr(oversubscribe as *const ()),
    ],
);
static EXECUTION: Table<4, 2> = Table::new(
    &raw const EXECUTION,
    [
        b".?AVExecutionResource@details@Concurrency@@",
        b".?AUIExecutionResource@Concurrency@@",
    ],
    [
        Ptr(resource_node as *const ()),
        Ptr(resource_id as *const ()),
        Ptr(remove as *const ()),
        Ptr(subscription_level as *const ()),
    ],
);
static ROOT: Table<8, 4> = Table::new(
    &raw const ROOT,
    [
        b".?AVFreeVirtualProcessorRoot@details@Concurrency@@",
        b".?AVVirtualProcessorRoot@details@Concurrency@@",
        b".?AUIVirtualProcessorRoot@Concurrency@@",
        b".?AUIExecutionResource@Concurrency@@",
    ],
    [
        Ptr(resource_node as *const ()),
        Ptr(resource_id as *const ()),
        Ptr(remove as *const ()),
        Ptr(subscription_level as *const ()),
        Ptr(root_id as *const ()),
        Ptr(dispatch::activate as *const ()),
        Ptr(dispatch::deactivate as *const ()),
        Ptr(dispatch::ensure_visible as *const ()),
    ],
);

#[derive(Clone, Copy, Eq, PartialEq)]
enum Version {
    Vc10,
    Vc11,
    Vc12,
    Vc14,
}

#[repr(C)]
struct Interface {
    table: usize,
    value: u32,
}

impl Interface {
    fn new(slots: &'static [Ptr], value: u32) -> Box<Self> {
        crate::com::register_static_ptr_slice(slots);
        Box::new(Self {
            table: slots.as_ptr() as usize,
            value,
        })
    }

    fn addr(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }
}

struct Core {
    interface: Box<Interface>,
    processor: u32,
}

struct Manager {
    interface: Box<Interface>,
    version: Version,
    refs: u32,
    node: Box<Interface>,
    cores: Vec<Core>,
    proxies: BTreeSet<usize>,
    _lease: resources::Lease,
}

impl Manager {
    fn acquire(version: Version) -> Self {
        let lease = resources::Lease::acquire();
        let mask = resources::allowed_processors();
        let slots: &[Ptr] = if version == Version::Vc10 {
            &MANAGER_10.slots
        } else {
            &MANAGER.slots
        };
        let cores = (0..usize::BITS)
            .filter(|&index| mask & (1usize << index) != 0)
            .map(|processor| Core {
                interface: Interface::new(&CORE.slots, processor),
                processor,
            })
            .collect();
        Self {
            interface: Interface::new(slots, 1),
            version,
            refs: 1,
            node: Interface::new(&NODE.slots, 0),
            cores,
            _lease: lease,
            proxies: BTreeSet::new(),
        }
    }

    fn reference(&mut self) -> u32 {
        self.refs = self.refs.saturating_add(1);
        self.interface.value = self.refs;
        self.refs
    }
}

#[derive(Clone, Copy)]
struct Limits {
    fixed: bool,
    roots: u32,
    factor: u32,
    stack: usize,
}

impl Limits {
    fn from_policy(policy: PolicyContainer, count: u32) -> Result<Self> {
        let get = |key: u32| policy.policies[key as usize];
        let max = get(POLICY_MAX_CONCURRENCY);
        let min = get(POLICY_MIN_CONCURRENCY);
        let factor = get(POLICY_TARGET_OVERSUBSCRIPTION);
        if get(POLICY_SCHEDULER_KIND) != 0 || max == 0 || factor == 0 || min > max {
            return Err(Error::Argument(c"pScheduler"));
        }
        // MaxExecutionResources means the number of hardware threads. An
        // explicit minimum can raise this bound (concrt.h PolicyElementKey).
        let roots = match (min, max) {
            (u32::MAX, u32::MAX) => count,
            (floor, u32::MAX) => count.max(floor),
            (_, limit) => limit,
        };
        let stack = get(POLICY_CONTEXT_STACK_SIZE) as usize * 1024;
        Ok(Self {
            roots,
            fixed: min == roots || min == u32::MAX,
            factor,
            stack,
        })
    }
}

struct Proxy {
    _interface: Box<Interface>,
    manager: usize,
    scheduler: usize,
    add_roots: usize,
    limits: Limits,
    requested: bool,
    delivering: Option<ThreadId>,
    observers: Option<[usize; 2]>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    External(ThreadId),
    Root(u32),
}

struct Resource {
    _interface: Box<Interface>,
    proxy: usize,
    processor: u32,
    kind: Kind,
    // A virtual processor can sleep with one bound execution context.
    worker: Option<usize>,
    subscribed: bool,
    wake_pending: bool,
    retiring: bool,
    observed: Option<bool>,
}

#[derive(Default)]
struct State {
    managers: BTreeMap<usize, Manager>,
    proxies: BTreeMap<usize, Proxy>,
    resources: BTreeMap<usize, Resource>,
    workers: BTreeMap<usize, dispatch::Worker>,
    subscriptions: HashMap<(usize, ThreadId), Vec<usize>>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));
static CHANGED: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Error {
    Argument(&'static CStr),
    Operation,
    Allocation,
}

type Result<T> = std::result::Result<T, Error>;

// The native C++ throw does not return through Rust. Only enter after
// dropping locks and any temporary vectors owned by Rust.
unsafe fn checked<T>(result: Result<T>) -> T {
    match result {
        Ok(value) => value,
        Err(Error::Argument(name)) => throw_std_failure(StdFailure::InvalidArgument, name.as_ptr()),
        Err(Error::Operation) => {
            throw_concurrency_failure(ConcurrencyFailure::InvalidOperation, None)
        }
        Err(Error::Allocation) => throw_bad_alloc(),
    }
}

fn method(object: usize, slot: u64, name: &'static CStr) -> Result<usize> {
    let argument = Error::Argument(name);
    let table = crate::crash::read_u64(object as u64).ok_or(argument)?;
    let address =
        crate::crash::read_u64(table.checked_add(slot * 8).ok_or(argument)?).ok_or(argument)?;
    if address == 0
        || !crate::crash::safe_read(address, &mut [0])
        || crate::audit_guest_callable(address as usize, "ConcRT resource manager").is_err()
    {
        return Err(argument);
    }
    Ok(address as usize)
}

// GetPolicy returns a value constructed into an out parameter. Its
// SchedulerPolicy destructor owns a policy bag only when this runtime
// constructed it. A guest callback cannot confer ownership of arbitrary
// memory by returning an unrecognized policy pointer.
static POLICIES: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

pub(super) fn allocate_policy(policy: PolicyContainer) -> *mut PolicyContainer {
    let ptr = Box::into_raw(Box::new(policy));
    POLICIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(ptr as usize);
    ptr
}

pub(super) unsafe fn take_policy(pointer: *mut PolicyContainer) -> Option<PolicyContainer> {
    if POLICIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(pointer as usize))
    {
        Some(*Box::from_raw(pointer))
    } else {
        None
    }
}

impl State {
    fn release(&mut self, address: usize) -> u32 {
        let Some(manager) = self.managers.get_mut(&address) else {
            return 0;
        };
        // Scheduler proxies own references independent of the caller.
        // A repeated public Release may not reclaim their topology.
        if manager.refs as usize <= manager.proxies.len() {
            return manager.refs;
        }
        manager.refs -= 1;
        manager.interface.value = manager.refs;
        if manager.refs == 0 {
            self.managers.remove(&address);
            0
        } else {
            manager.refs
        }
    }

    fn for_node(&self, node: usize) -> Option<&Manager> {
        self.managers.values().find(|m| m.node.addr() == node)
    }

    fn for_core(&self, core: usize) -> Option<(&Manager, usize)> {
        self.managers.values().find_map(|m| {
            m.cores
                .iter()
                .position(|c| c.interface.addr() == core)
                .map(|i| (m, i))
        })
    }

    fn register(
        &mut self,
        manager: usize,
        scheduler: usize,
        add_roots: usize,
        policy: PolicyContainer,
    ) -> Result<usize> {
        let owner = self.managers.get_mut(&manager).ok_or(Error::Operation)?;
        let limits = Limits::from_policy(policy, owner.cores.len() as u32)?;
        let observers = if limits.fixed {
            Some([
                method(scheduler, 5, c"pScheduler")?,
                method(scheduler, 6, c"pScheduler")?,
            ])
        } else {
            None
        };
        let interface = Interface::new(&SCHEDULER.slots, 0);
        let address = interface.addr();
        owner.reference();
        owner.proxies.insert(address);
        self.proxies.insert(
            address,
            Proxy {
                _interface: interface,
                manager,
                scheduler,
                add_roots,
                limits,
                requested: false,
                delivering: None,
                observers,
            },
        );
        Ok(address)
    }

    fn resource(&mut self, proxy: usize, processor: u32, kind: Kind) -> usize {
        let (slots, id): (&[Ptr], u32) = match kind {
            Kind::External(_) => (&EXECUTION.slots, processor),
            Kind::Root(id) => (&ROOT.slots, id),
        };
        let interface = Interface::new(slots, id);
        let address = interface.addr();
        self.resources.insert(
            address,
            Resource {
                _interface: interface,
                proxy,
                processor,
                kind,
                worker: None,
                subscribed: matches!(kind, Kind::External(_)),
                wake_pending: false,
                retiring: false,
                observed: None,
            },
        );
        address
    }

    fn level(&self, manager: usize, processor: u32) -> u32 {
        self.resources
            .values()
            .filter(|r| {
                r.processor == processor
                    && r.subscribed
                    && self
                        .proxies
                        .get(&r.proxy)
                        .is_some_and(|p| p.manager == manager)
            })
            .count() as u32
    }

    fn processors(&self, proxy: usize) -> Result<Vec<u32>> {
        let manager = self.proxies.get(&proxy).ok_or(Error::Operation)?.manager;
        let owner = self.managers.get(&manager).ok_or(Error::Operation)?;
        let mask = resources::allowed_processors();
        let mut processors: Vec<_> = owner
            .cores
            .iter()
            .map(|c| c.processor)
            .filter(|&cpu| mask & (1usize << cpu) != 0)
            .collect();
        if processors.is_empty() {
            return Err(Error::Operation);
        }
        processors.sort_by_key(|&cpu| {
            let claims = self
                .resources
                .values()
                .filter(|r| {
                    r.processor == cpu
                        && !r.retiring
                        && self
                            .proxies
                            .get(&r.proxy)
                            .is_some_and(|p| p.manager == manager)
                })
                .count();
            (self.level(manager, cpu), claims)
        });
        Ok(processors)
    }

    fn subscribe(&mut self, proxy: usize) -> Result<usize> {
        // MSVCR110 x64 SchedulerProxy and ExecutionResource keep a
        // nesting count per thread. Re-subscribing to the current
        // scheduler returns the same resource without double counting
        // that thread in CurrentSubscriptionLevel.
        let thread = std::thread::current().id();
        let manager = self.proxies.get(&proxy).ok_or(Error::Operation)?.manager;
        let key = (manager, thread);
        let previous = self.subscriptions.get(&key).and_then(|v| v.last()).copied();
        let address = if let Some(old) = previous.filter(|h| self.resources[h].proxy == proxy) {
            old
        } else {
            let cpus = self.processors(proxy)?;
            let current = previous
                .map(|h| self.resources[&h].processor)
                .unwrap_or_else(|| unsafe {
                    crate::kernel32::threads::GetCurrentProcessorNumber()
                });
            let cpu = if cpus.contains(&current) {
                current
            } else {
                cpus[0]
            };
            self.resource(proxy, cpu, Kind::External(thread))
        };
        self.subscriptions.entry(key).or_default().push(address);
        Ok(address)
    }

    fn oversubscribe(&mut self, proxy: usize, resource: usize) -> Result<usize> {
        let Some(source) = self.resources.get(&resource).filter(|r| !r.retiring) else {
            return Err(Error::Argument(c"pExecutionResource"));
        };
        if source.proxy != proxy {
            return Err(Error::Operation);
        }
        let processor = source.processor;
        Ok(self.resource(
            proxy,
            processor,
            Kind::Root(next_id(&NEXT_VIRTUAL_PROCESSOR_ID)),
        ))
    }

    fn initial(&mut self, address: usize, subscribe: bool) -> Result<Delivery> {
        let proxy = self.proxies.get(&address).ok_or(Error::Operation)?;
        if proxy.requested {
            return Err(Error::Operation);
        }
        let Limits {
            roots: count,
            factor,
            ..
        } = proxy.limits;
        let mut roots = Vec::new();
        let footprint = u64::from(count)
            * (size_of::<Resource>() + size_of::<Interface>() + size_of::<usize>()) as u64;
        if count > i32::MAX as u32
            || footprint > crate::process::physical_memory()
            || roots.try_reserve_exact(count as usize).is_err()
        {
            return Err(Error::Allocation);
        }
        let mut processors = self.processors(address)?;
        let subscription = if subscribe {
            let sub = self.subscribe(address)?;
            let current = self.resources[&sub].processor;
            // Other processors on this node are idle candidates first.
            processors.sort_by_key(|&cpu| cpu == current);
            sub
        } else {
            0
        };
        let distinct = (count.div_ceil(factor) as usize).min(processors.len());
        // Spread roots as evenly as possible over the selected cores. If
        // necessary exceed TargetOversubscriptionFactor to reach the
        // scheduler's requested concurrency.
        for index in 0..count as usize {
            let cpu = processors[index % distinct];
            roots.push(self.resource(
                address,
                cpu,
                Kind::Root(next_id(&NEXT_VIRTUAL_PROCESSOR_ID)),
            ));
        }
        let proxy = self.proxies.get_mut(&address).unwrap();
        proxy.requested = true;
        proxy.delivering = Some(std::thread::current().id());
        Ok(Delivery {
            scheduler: proxy.scheduler,
            add: proxy.add_roots,
            subscription,
            roots,
        })
    }

    fn remove(&mut self, address: usize, scheduler: usize) -> Result<()> {
        if scheduler == 0 {
            return Err(Error::Argument(c"pScheduler"));
        }
        let resource = self.resources.get_mut(&address).ok_or(Error::Operation)?;
        let proxy = self.proxies.get(&resource.proxy).ok_or(Error::Operation)?;
        if proxy.scheduler != scheduler || resource.retiring {
            return Err(Error::Operation);
        }
        if let Kind::External(owner) = resource.kind {
            if owner != std::thread::current().id() {
                return Err(Error::Operation);
            }
            let key = (proxy.manager, owner);
            let stack = self.subscriptions.get_mut(&key).ok_or(Error::Operation)?;
            if stack.last() != Some(&address) {
                return Err(Error::Operation);
            }
            stack.pop();
            if stack.last() == Some(&address) {
                return Ok(());
            }
            if stack.is_empty() {
                self.subscriptions.remove(&key);
            }
        }
        if resource.worker.is_some()
            || (proxy.delivering.is_some() && matches!(resource.kind, Kind::Root(_)))
        {
            resource.subscribed = false;
            resource.retiring = true;
            CHANGED.notify_all();
        } else {
            self.resources.remove(&address);
        }
        Ok(())
    }

    fn shutdown(&mut self, address: usize) -> Result<()> {
        let proxy = self.proxies.get(&address).ok_or(Error::Operation)?;
        if proxy.delivering.is_some()
            || self.workers.values().any(|w| w.proxy == address)
            || self
                .resources
                .values()
                .any(|r| r.proxy == address && matches!(r.kind, Kind::External(_)))
        {
            return Err(Error::Operation);
        }
        let manager = proxy.manager;
        self.resources.retain(|_, r| r.proxy != address);
        self.proxies.remove(&address);
        if let Some(owner) = self.managers.get_mut(&manager) {
            owner.proxies.remove(&address);
        }
        self.release(manager);
        Ok(())
    }
}

struct Delivery {
    scheduler: usize,
    add: usize,
    subscription: usize,
    roots: Vec<usize>,
}

fn create(version: Version) -> usize {
    let mut state = state();
    if let Some(manager) = state.managers.values_mut().find(|m| m.version == version) {
        manager.reference();
        return manager.interface.addr();
    }
    let manager = Manager::acquire(version);
    let address = manager.interface.addr();
    state.managers.insert(address, manager);
    address
}

pub(crate) unsafe extern "win64" fn vc10() -> usize {
    create(Version::Vc10)
}
pub(crate) unsafe extern "win64" fn vc11() -> usize {
    create(Version::Vc11)
}
pub(crate) unsafe extern "win64" fn vc12() -> usize {
    create(Version::Vc12)
}
pub(crate) unsafe extern "win64" fn vc14() -> usize {
    create(Version::Vc14)
}

unsafe extern "win64" fn reference(address: usize) -> u32 {
    state()
        .managers
        .get_mut(&address)
        .map_or(0, Manager::reference)
}

unsafe extern "win64" fn release(address: usize) -> u32 {
    state().release(address)
}

unsafe fn scheduler_policy(address: usize, scheduler: usize, version: u32) -> Result<usize> {
    if scheduler == 0 {
        return Err(Error::Argument(c"pScheduler"));
    }
    if version != VERSION_1 {
        return Err(Error::Argument(c"version"));
    }
    if !state().managers.contains_key(&address) {
        return Err(Error::Operation);
    }
    let get_policy = method(scheduler, 2, c"pScheduler")?;
    let add_roots = method(scheduler, 3, c"pScheduler")?;
    let mut value = SchedulerPolicy {
        policy_container: std::ptr::null_mut(),
    };
    // IScheduler::GetPolicy returns a non-trivial class by value. Win64
    // places the result buffer in RDX, following this in RCX.
    crate::call_guest8(
        get_policy,
        scheduler as u64,
        (&mut value as *mut _) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    let policy = take_policy(value.policy_container).ok_or(Error::Argument(c"pScheduler"))?;
    state().register(address, scheduler, add_roots, policy)
}

unsafe extern "win64" fn register(address: usize, scheduler: usize, version: u32) -> usize {
    checked(scheduler_policy(address, scheduler, version))
}

unsafe extern "win64" fn node_count(address: usize) -> u32 {
    u32::from(state().managers.contains_key(&address))
}

unsafe extern "win64" fn first_node(address: usize) -> usize {
    state().managers.get(&address).map_or(0, |m| m.node.addr())
}

unsafe extern "win64" fn next_node(_node: usize) -> usize {
    // A single processor group and NUMA node are visible to the guest.
    0
}

unsafe extern "win64" fn node_id(node: usize) -> u32 {
    state().for_node(node).map_or(u32::MAX, |_| 0)
}

unsafe extern "win64" fn core_count(node: usize) -> u32 {
    state().for_node(node).map_or(0, |m| m.cores.len() as u32)
}

unsafe extern "win64" fn first_core(node: usize) -> usize {
    state()
        .for_node(node)
        .and_then(|m| m.cores.first())
        .map_or(0, |c| c.interface.addr())
}

unsafe extern "win64" fn next_core(core: usize) -> usize {
    state()
        .for_core(core)
        .and_then(|(m, i)| m.cores.get(i + 1))
        .map_or(0, |c| c.interface.addr())
}

unsafe extern "win64" fn core_id(core: usize) -> u32 {
    state()
        .for_core(core)
        .map_or(u32::MAX, |(m, i)| m.cores[i].processor)
}

// MSVC 14.16 concrtrm.h explicitly defines this debug-only test hook
// as a no-op in retail builds. VC10 and VC11+ retail slots return directly.
unsafe extern "win64" fn create_node_topology(
    _this: usize,
    _nodes: u32,
    _cores: *const u32,
    _distances: *const *const u32,
    _groups: *const u32,
) {
}

unsafe extern "win64" fn request_initial(proxy: usize, subscribe: u8) -> usize {
    let delivery = state().initial(proxy, subscribe != 0);
    let mut delivery = checked(delivery);
    crate::call_guest8(
        delivery.add,
        delivery.scheduler as u64,
        delivery.roots.as_mut_ptr() as u64,
        delivery.roots.len() as u64,
        0,
        0,
        0,
        0,
        0,
    );
    state().finish_delivery(proxy);
    notifications::publish();
    delivery.subscription
}

unsafe extern "win64" fn shutdown(proxy: usize) {
    let result = dispatch::shutdown(proxy);
    checked(result)
}

unsafe extern "win64" fn subscribe(proxy: usize) -> usize {
    let result = state().subscribe(proxy);
    let resource = checked(result);
    notifications::publish();
    resource
}

unsafe extern "win64" fn oversubscribe(proxy: usize, resource: usize) -> usize {
    let result = state().oversubscribe(proxy, resource);
    let root = checked(result);
    notifications::publish();
    root
}

unsafe extern "win64" fn resource_node(resource: usize) -> u32 {
    if state().resources.contains_key(&resource) {
        0
    } else {
        u32::MAX
    }
}

unsafe extern "win64" fn resource_id(resource: usize) -> u32 {
    state()
        .resources
        .get(&resource)
        .map_or(u32::MAX, |r| r.processor)
}

unsafe extern "win64" fn root_id(root: usize) -> u32 {
    match state().resources.get(&root).map(|r| r.kind) {
        Some(Kind::Root(id)) => id,
        _ => u32::MAX,
    }
}

unsafe extern "win64" fn remove(resource: usize, scheduler: usize) {
    let result = state().remove(resource, scheduler);
    checked(result);
    notifications::publish();
}

unsafe extern "win64" fn subscription_level(resource: usize) -> u32 {
    let state = state();
    let Some(r) = state.resources.get(&resource) else {
        return 0;
    };
    let Some(p) = state.proxies.get(&r.proxy) else {
        return 0;
    };
    state.level(p.manager, r.processor)
}

#[cfg(test)]
mod tests;
