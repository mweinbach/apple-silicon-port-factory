use super::*;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);

fn native(ptr: *const ()) -> usize {
    let address = ptr as usize;
    crate::register_native_va(address as u64, address);
    address
}

#[test]
fn managers_balance_per_runtime_references_and_publish_one_masked_node() {
    unsafe {
        let name = "?CreateResourceManager@Concurrency@@YAPEAUIResourceManager@1@XZ";
        let mut live = BTreeSet::new();
        for (dll, get) in [
            ("msvcr100.dll", vc10 as unsafe extern "win64" fn() -> usize),
            ("msvcr110.dll", vc11),
            ("msvcr120.dll", vc12),
            ("concrt140.dll", vc14),
        ] {
            assert_eq!(crate::lookup(dll, name), Some(get as *const ()));
            let manager = get();
            assert!(live.insert(manager));
            assert_eq!(get(), manager);
            assert_eq!(reference(manager), 3);
            assert_eq!(release(manager), 2);
            assert_eq!(release(manager), 1);
            let is_vc10 = dll == "msvcr100.dll";
            // The retail debug hook has an empty body. A compiler can
            // emit distinct copies in different codegen units. Verify
            // the actual slot, dispatch it and check topology and input.
            let slots: &[Ptr] = if is_vc10 {
                &MANAGER_10.slots
            } else {
                &MANAGER.slots
            };
            let index = if is_vc10 { 3 } else { 5 };
            let target = method(manager, index, c"manager").unwrap();
            assert_eq!(target, slots[index as usize].0 as usize);
            let mut cores = [31u32, 17];
            let mut groups = [0u32, 1];
            let before = first_node(manager);
            crate::call_guest8(
                target,
                manager as u64,
                2,
                cores.as_mut_ptr() as u64,
                0,
                groups.as_mut_ptr() as u64,
                0,
                0,
                0,
            );
            assert_eq!(first_node(manager), before);
            assert_eq!((cores, groups), ([31, 17], [0, 1]));
            if is_vc10 {
                continue;
            }
            assert_eq!(node_count(manager), 1);
            let node = first_node(manager);
            assert_ne!(node, 0);
            assert_eq!(node_id(node), 0);
            assert_eq!(next_node(node), 0);
            let mut mask = 0usize;
            let mut core = first_core(node);
            while core != 0 {
                let bit = 1usize << core_id(core);
                assert_eq!(mask & bit, 0);
                mask |= bit;
                core = next_core(core);
            }
            assert_eq!(core_count(node), mask.count_ones());
            assert_eq!(mask, resources::allowed_processors());
        }
        for manager in live {
            assert_eq!(release(manager), 0);
            assert_eq!(reference(manager), 0);
            assert_eq!(first_node(manager), 0);
        }
        assert_eq!(crate::lookup("msvcr90.dll", name), None);
    }
}

#[repr(C)]
struct Scheduler {
    table: usize,
    policies: AtomicU32,
    idle: AtomicU32,
    busy: AtomicU32,
    roots: Mutex<Vec<usize>>,
}

impl Scheduler {
    fn new(table: &[usize; 7]) -> Self {
        Self {
            table: table.as_ptr() as usize,
            policies: AtomicU32::new(0),
            idle: AtomicU32::new(0),
            busy: AtomicU32::new(0),
            roots: Mutex::new(Vec::new()),
        }
    }
    fn address(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }
}

unsafe extern "win64" fn policy(
    this: *const Scheduler,
    value: *mut SchedulerPolicy,
) -> *mut SchedulerPolicy {
    (*this).policies.fetch_add(1, SeqCst);
    super::super::scheduler_policy_ctor(value);
    super::super::scheduler_policy_set_concurrency_limits(value, 1, 3);
    super::super::scheduler_policy_set_value(value, POLICY_TARGET_OVERSUBSCRIPTION, 2);
    value
}

unsafe extern "win64" fn add(this: *const Scheduler, values: *const usize, count: u32) {
    let mut roots = (*this).roots.lock().unwrap();
    for i in 0..count as usize {
        let root = values.add(i).read_unaligned();
        if root_id(root) != u32::MAX {
            roots.push(root);
        }
    }
}

fn scheduler_table() -> [usize; 7] {
    [
        0,
        0,
        native(policy as *const ()),
        native(add as *const ()),
        0,
        native(idle as *const ()),
        native(busy as *const ()),
    ]
}

#[test]
fn scheduler_registration_respects_policy_and_thread_owned_subscriptions() {
    unsafe {
        let manager = vc14();
        let table = scheduler_table();
        let scheduler = Scheduler::new(&table);
        let owner = scheduler.address();
        assert_eq!(
            scheduler_policy(manager, 0, VERSION_1),
            Err(Error::Argument(c"pScheduler"))
        );
        assert_eq!(
            scheduler_policy(manager, owner, 1),
            Err(Error::Argument(c"version"))
        );
        assert_eq!(scheduler.policies.load(SeqCst), 0);
        let proxy = register(manager, owner, VERSION_1);
        assert_eq!(scheduler.policies.load(SeqCst), 1);
        assert_eq!(release(manager), 1);
        let subscription = request_initial(proxy, 1);
        assert_eq!(release(manager), 1); // The proxy still owns its reference.
        assert_eq!(subscribe(proxy), subscription);
        assert_eq!(subscription_level(subscription), 1);
        remove(subscription, owner);
        assert_ne!(subscription, 0);
        assert_eq!(subscription_level(subscription), 1);
        let roots = scheduler.roots.lock().unwrap().clone();
        assert_eq!(roots.len(), 3);
        assert_ne!(root_id(roots[0]), root_id(roots[1]));
        assert_eq!(resource_id(roots[0]), resource_id(roots[2]));
        assert_eq!(resource_node(roots[0]), 0);
        assert!(matches!(
            state().initial(proxy, false),
            Err(Error::Operation)
        ));
        let extra = oversubscribe(proxy, subscription);
        assert_eq!(resource_id(extra), resource_id(subscription));
        assert_eq!(subscription_level(extra), 1);
        assert_eq!(
            state().remove(subscription, 0),
            Err(Error::Argument(c"pScheduler"))
        );
        assert_eq!(
            state().remove(subscription, owner + 1),
            Err(Error::Operation)
        );
        assert_eq!(
            std::thread::spawn(move || state().remove(subscription, owner))
                .join()
                .unwrap(),
            Err(Error::Operation)
        );
        assert_eq!(state().shutdown(proxy), Err(Error::Operation));
        remove(subscription, owner);
        assert_eq!(subscription_level(extra), 0);
        remove(extra, owner);
        remove(roots[0], owner);
        shutdown(proxy);
        assert_eq!(reference(manager), 0);
        assert_eq!(root_id(roots[1]), u32::MAX);
    }
}

#[repr(C)]
struct Execution {
    table: usize,
    owner: usize,
    root: usize,
    thread: AtomicUsize,
    events: mpsc::Sender<u32>,
    gate: Mutex<mpsc::Receiver<()>>,
}

unsafe extern "win64" fn owner(this: *const Execution) -> usize {
    (*this).owner
}
unsafe extern "win64" fn worker(this: *const Execution) -> usize {
    (*this).thread.load(SeqCst)
}
unsafe extern "win64" fn attach(this: *const Execution, worker: usize) {
    (*this).thread.store(worker, SeqCst);
}
unsafe extern "win64" fn dispatch_context(this: *const Execution, flags: *const u32) {
    let execution = &*this;
    if flags.read_unaligned() != 8 || flags.add(1).read_unaligned() != 0 || worker(this) == 0 {
        return;
    }
    let _ = execution.events.send(1);
    if execution
        .gate
        .lock()
        .unwrap()
        .recv_timeout(TIMEOUT)
        .is_err()
    {
        return;
    }
    let early = dispatch::deactivate(execution.root, this as usize);
    let _ = execution.events.send(2 * u32::from(early));
    let late = dispatch::deactivate(execution.root, this as usize);
    let _ = execution.events.send(3 * u32::from(late));
}

#[test]
fn activation_consumes_exactly_one_early_notification_before_parking() {
    unsafe {
        let table = scheduler_table();
        let scheduler = Scheduler::new(&table);
        let manager = vc11();
        let proxy = register(manager, scheduler.address(), VERSION_1);
        assert_eq!(request_initial(proxy, 0), 0);
        let root = scheduler.roots.lock().unwrap()[0];
        let methods = [
            0,
            native(owner as *const ()),
            native(worker as *const ()),
            native(attach as *const ()),
            native(dispatch_context as *const ()),
        ];
        let (events, listener) = mpsc::channel();
        let (start, gate) = mpsc::channel();
        let context = Box::into_raw(Box::new(Execution {
            table: methods.as_ptr() as usize,
            owner: scheduler.address(),
            root,
            thread: AtomicUsize::new(0),
            events,
            gate: Mutex::new(gate),
        }));
        let object = context as usize;
        dispatch::bind_context(proxy, object);
        let bound = worker(context);
        assert_ne!(bound, 0);
        dispatch::bind_context(proxy, object);
        assert_eq!(worker(context), bound);
        dispatch::unbind_context(proxy, object);
        assert!(!state().workers.contains_key(&bound));
        attach(context, 0);
        dispatch::activate(root, object);
        assert_eq!(listener.recv_timeout(TIMEOUT).unwrap(), 1);
        assert_eq!(subscription_level(root), 1);
        dispatch::activate(root, object);
        start.send(()).unwrap();
        assert_eq!(listener.recv_timeout(TIMEOUT).unwrap(), 2);
        let deadline = Instant::now() + TIMEOUT;
        while subscription_level(root) != 0 && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(subscription_level(root), 0);
        assert_eq!(listener.try_recv(), Err(mpsc::TryRecvError::Empty));
        dispatch::activate(root, object);
        assert_eq!(listener.recv_timeout(TIMEOUT).unwrap(), 3);
        shutdown(proxy);
        drop(Box::from_raw(context));
        assert_eq!(release(manager), 0);
    }
}

unsafe extern "win64" fn fixed_policy(
    this: *const Scheduler,
    value: *mut SchedulerPolicy,
) -> *mut SchedulerPolicy {
    (*this).policies.fetch_add(1, SeqCst);
    let count = resources::allowed_processors().count_ones();
    super::super::scheduler_policy_ctor(value);
    super::super::scheduler_policy_set_concurrency_limits(value, count, count);
    value
}

unsafe extern "win64" fn idle(this: *const Scheduler, values: *const usize, count: u32) {
    for i in 0..count as usize {
        let root = values.add(i).read_unaligned();
        if root_id(root) != u32::MAX && subscription_level(root) == 0 {
            (*this).idle.fetch_add(1, SeqCst);
        }
    }
}

unsafe extern "win64" fn busy(this: *const Scheduler, values: *const usize, count: u32) {
    for i in 0..count as usize {
        let root = values.add(i).read_unaligned();
        if root_id(root) != u32::MAX && subscription_level(root) != 0 {
            (*this).busy.fetch_add(1, SeqCst);
        }
    }
}

#[test]
fn fixed_scheduler_observes_external_subscription_transitions_once_per_core() {
    unsafe {
        let mut fixed = scheduler_table();
        fixed[2] = native(fixed_policy as *const ());
        let exact = Scheduler::new(&fixed);
        let other = scheduler_table();
        let elastic = Scheduler::new(&other);
        let manager = vc12();
        let p = register(manager, exact.address(), VERSION_1);
        let q = register(manager, elastic.address(), VERSION_1);
        let cores = resources::allowed_processors().count_ones();
        assert_eq!(request_initial(p, 0), 0);
        assert_eq!(exact.idle.load(SeqCst), cores);
        assert_eq!(exact.busy.load(SeqCst), 0);
        let first = subscribe(q);
        assert_eq!(exact.busy.load(SeqCst), 1);
        let nested = subscribe(q);
        assert_eq!(first, nested);
        assert_eq!(exact.busy.load(SeqCst), 1);
        remove(nested, elastic.address());
        assert_eq!(exact.idle.load(SeqCst), cores);
        remove(first, elastic.address());
        assert_eq!(exact.idle.load(SeqCst), cores + 1);
        assert_eq!(elastic.busy.load(SeqCst), 0);
        assert_eq!(elastic.idle.load(SeqCst), 0);
        shutdown(p);
        shutdown(q);
        assert_eq!(release(manager), 0);
    }
}
