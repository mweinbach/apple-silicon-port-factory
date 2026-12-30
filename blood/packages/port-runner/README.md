# Runner source guide

Start in [runtime.blood](runtime.blood) for configuration, orchestration and the
host call router. The package shares a namespace. Helpers below preserve the
existing service effects, synchronization, call order and dispatch identifiers.

| Question | Files |
|---|---|
| Who owns guest state, locks and thread context? | [Shared state](runner_state.blood), [context conversion](runner_context.blood), [context dispatch](runner_thread_dispatch.blood), [threads](threads.blood) |
| How does a Windows process start and stop? | [Launch](runner_launch.blood), [children](runner_children.blood), [CRT spawn](runner_spawn.blood), [prefix mounts](runner_prefix.blood) |
| How is a guest fault handled? | [Burst page](runner_burst.blood), [guest execution](runner_execution.blood), [fault handling](runner_faults.blood), [exceptions](eh.blood) |
| Where are imports, data and hooks wired? | [Registration](bands.blood), [synchronization](runner_mapper_sync.blood), [DLL search](runner_dll_search.blood), [export helpers](runner_export_helpers.blood) |
| Which host handles a call? | [NTDLL](dispatch_ntdll.blood), [Kernel32](dispatch_kernel32.blood), [CRT](dispatch_crt.blood), [user/GDI](dispatch_user.blood), [direct](w_direct_dispatch.blood), [extensions](ext_dispatch.blood) |
| What can reenter guest code? | [Services](runner_services.blood), [callbacks](runner_callbacks.blood), [nested guest entry](runner_callback_entry.blood) |

From the root, run `./dev test port-runner -k 'runner context roundtrip'` for
CPU conversion, `./dev catalogs registry` for the full builtin registry and
`./dev build runner` for an executable. The release test wrapper stages universal
shards. Keep separate stores for the runner binary and its tests. A successful
link or export lookup alone cannot establish guest behavior.

Use [the package guide](../../../docs/ARCHITECTURE.md) to follow a call into a
provider or test a leaf independently. Transactions that take a subsystem slot
must release it before any guest reentry.
