"""Paired decisions. A whole independent run contributes one value per metric."""

from dataclasses import dataclass
import math
from statistics import median

from frames import PACING, STATS
from proof import require


@dataclass(frozen=True)
class Interval:
    center: float
    low: float
    high: float

    def __str__(self):
        return f"{self.center:+.5g} [{self.low:+.5g}, {self.high:+.5g}]"


def interval(samples):
    """Exact central sign interval for a population median, at least 95%.

    Exclude k observations at each end only while both binomial tails
    through k sum to <= .05. Ties make this conservative.
    """
    s = sorted(samples)
    n = len(s)
    require(n >= 10 and all(math.isfinite(x) for x in s), "need at least ten finite paired runs")
    k, tail = 0, 1
    while 40 * (tail + math.comb(n, k + 1)) <= 2**n:
        k += 1
        tail += math.comb(n, k)
    return Interval(median(s), s[k], s[-k - 1])


def savings(pairs, metric, relative):
    # The reader puts A first even when B actually ran first. In A/A,
    # positive means the second unchanged process finished faster.
    for _, a, b in pairs:
        delta = a[metric] - b[metric]
        yield 100 * delta / a[metric] if relative else delta


def by_order(pairs, metric, relative):
    return [median(savings([p for p in pairs if p[0] == order], metric, relative)) for order in ("AB", "BA")]


def above(value, threshold):
    # The profiler writes four decimal places. Allow only roundoff when
    # subtracting doubles at inclusive thresholds, never for exclusion of zero.
    return value >= threshold or math.isclose(value, threshold, rel_tol=1e-12)


def assess(scene, role, controls, trials):
    """Return every failed statistical guard for this predeclared scene."""
    print(f"\n{scene} ({role})  {len(controls)} A/A, {len(trials)} alternating A/B pairs")
    print("  Positive saves time. A and B are run medians in ms. Paired changes show")
    print("  median [>=95% interval]. Order columns give AB and BA median savings in %.")
    failures = []
    metrics = ["group_ms"] + [f"{k}.{q}" for k in PACING for q in STATS]
    for metric in metrics:
        control = interval(savings(controls, metric, True))
        change = interval(savings(trials, metric, True))
        delta = interval(savings(trials, metric, False))
        orders = by_order(trials, metric, True)
        a, b = (median(p[i][metric] for p in trials) for i in (1, 2))
        print(
            f"  {metric:12} A {a:.5g} B {b:.5g} | A/A % {control} | A/B % {change}"
            f" | ms {delta} | order {orders[0]:+.5g}, {orders[1]:+.5g}"
        )
        problems = []
        if not control.low <= 0 <= control.high:
            problems.append("directional A/A drift")
        if not above(2, max(abs(control.low), abs(control.high))):
            problems.append("A/A noise exceeds 2%")
        if not above(change.low, -2):
            problems.append(
                "repeatable regression >2%"
                if not above(change.high, -2)
                else "cannot rule out a regression >2%"
            )
        if not above(min(orders), -2):
            problems.append("regression >2% in one run order")

        if role == "target" and metric in ("group_ms", "gpu.mean"):
            # Require a meaningful point estimate AND a paired interval beyond
            # the unchanged-run envelope on the same scale. Check both orders.
            def win(relative, threshold):
                aa = control if relative else interval(savings(controls, metric, False))
                ab = change if relative else delta
                floor = max(abs(aa.low), abs(aa.high))
                return (
                    above(ab.center, threshold)
                    and ab.low > floor
                    and min(by_order(trials, metric, relative)) > floor
                )

            if metric == "group_ms" and not win(True, 10):
                problems.append("need a >=10% group saving beyond A/A in both orders")
            if metric == "gpu.mean":
                ab, ba = by_order(trials, metric, False)
                print(
                    f"    A/A ms {interval(savings(controls, metric, False))} | order ms {ab:+.5g}, {ba:+.5g}"
                )
                if not (win(False, 0.25) or win(True, 2)):
                    problems.append("need >=0.25 ms or >=2% GPU frame saving beyond A/A in both orders")
        if problems:
            failures.extend(f"{scene} {metric}: {problem}" for problem in problems)
            print("    HOLD  " + ", ".join(problems))
        else:
            print("    PASS")
    for metric in ("fps", "peak_bytes", "encoder_busy_ms", "mixed_ms"):
        a, b = (median(p[i][metric] for p in trials) for i in (1, 2))
        print(f"  {metric} (descriptive median) A {a:.8g} B {b:.8g}")
    return failures
