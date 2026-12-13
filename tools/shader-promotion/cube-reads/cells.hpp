// Host reference for cube_cells. Coordinates are in 1/256 texels with
// the half-texel bias still present. No shader adjacency table is used.
#include <optional>

struct CellOutput { Vector scalar, paired, unit, fault, echo; };
static_assert(sizeof(CellOutput) == 5 * 16);

static Vector cube_tap(int x, int y, int n, Word face, Word mip) {
    if (x >= 0 && y >= 0 && x < n && y < n) return reference(x, y, face, mip);
    // Project a single edge crossing onto its new, unique major axis.
    const int u = std::clamp(2*x + 1 - n, -n, n);
    const int v = std::clamp(2*y + 1 - n, -n, n);
    const int h = n - 1;
    const int rays[][3] = {{h,-v,-u}, {-h,-v,u}, {u,h,v}, {u,-h,-v}, {u,-v,h}, {-u,-v,-h}};
    const auto& [a, b, c] = rays[face];
    const int major[] = {a, -a, b, -b, c, -c};
    const int s[] = {-c, c, a, a, a, -a};
    const int t[] = {-b, -b, c, -c, -b, -b};
    const int f = int(std::find(major, major + 6, n) - major);
    require(f < 6 && std::abs(s[f]) < n && std::abs(t[f]) < n, "edge projection");
    return reference((s[f] + n) / 2, (t[f] + n) / 2, f, mip);
}

static Vector cell_reference(Vector q, Word first, bool damaged) {
    const Word mip = first + q[3];
    const int n = int(width >> mip);
    const int x = int(q[0]) - 128, y = int(q[1]) - 128;
    const int i = x >> 8, j = y >> 8;
    const int fx = x - 256*i, fy = y - 256*j;
    const int home_x = std::clamp(i, 0, n-1), home_y = std::clamp(j, 0, n-1);
    std::array<double, 4> sum{};
    auto add = [&](int u, int v, int weight) {
        auto rgba = cube_tap(u, v, n, q[2], mip);
        for (int k = 0; k < 4; ++k) {
            double value = std::bit_cast<float>(rgba[k]);
            if (damaged && k == 0 && u == home_x && v == home_y) value *= 0.5;
            sum[k] += value * weight;
        }
    };
    for (int dy : {0, 1}) {
        for (int dx : {0, 1}) {
            const int w = (dx ? fx : 256-fx) * (dy ? fy : 256-fy);
            if (!w) continue;
            const int u = i + dx, v = j + dy;
            if ((u < 0 || u >= n) && (v < 0 || v >= n)) {
                // The absent diagonal contributes one third to each incident face.
                add(home_x, home_y, w);
                add(u, home_y, w);
                add(home_x, v, w);
            } else {
                add(u, v, 3*w);
            }
        }
    }
    // This fixture has fewer than 30 significant bits in the exact
    // numerator. Binary64 separates non-ties, and dyadic ties are exact.
    Vector result{};
    for (int k = 0; k < 4; ++k)
        result[k] = std::bit_cast<Word>(float(sum[k] / (3 * 65536)));
    return result;
}

static std::vector<Vector> cell_requests(Word first) {
    std::vector<Vector> rows;
    auto append = [&](int x, int y, Word face, Word mip, Word mask = ~0u) {
        const bool live = (mask >> (rows.size() % 32)) & 1u;
        rows.push_back({Word(x+128), Word(y+128), live ? face : 6u, mip});
    };
    for (Word m = 0; m + first < levels; ++m) {
        const int last = int(width >> (first+m)) - 1;
        for (Word face = 0; face < 6; ++face) {
            for (int y : {-1, 0, 1}) {
                for (int x : {-1, 0, 1}) {
                    for (int lane = 0; lane < 32; ++lane) {
                        auto axis = [&](int edge, int step) {
                            const int d = 128 - (lane * step) % 128;
                            return edge < 0 ? -d : edge > 0 ? 256*last+d : last ? d : 0;
                        };
                        append(axis(x, 13), axis(y, 29), face, m, face % 2 ? 0x80008422u : ~0u);
                    }
                }
            }
        }
        // One or both fractions zero, including the final texel.
        for (int lane = 0; lane < 32; ++lane)
            append(lane & 1 ? -17 : 0, 256*last + (lane & 2 ? 53 : 0), lane % 6, m);
    }
    if (levels-first >= 3) {
        // Equal parity alone cannot identify the face, mip or cell.
        // Include both repeated runs and a return to the first cell.
        for (int lane = 0; lane < 32; ++lane) {
            const int tag = lane % 8;
            const int cell = tag == 3 || tag == 4 ? 2 : tag == 6 ? 1 : 0;
            append(256*cell + lane+1, 255-lane, tag == 1, tag == 2, 0x8ffffffeu);
        }
    }
    return rows;
}

static void check_cells(Probe& probe, id<MTLTexture> view, Word first) {
    require(probe.pipeline.threadExecutionWidth == 32, "32-lane cell probe");
    const auto rows = cell_requests(first);
    require(rows.size() % 32 == 0, "whole SIMD groups");
    const auto data = probe.dispatch<CellOutput>(view, rows, 32);
    size_t active = 0, followers = 0, errors = 0, faults = 0;
    for (size_t base = 0; base < rows.size(); base += 32) {
        // Derive ownership in lane order without ballot or packed-key arithmetic.
        using Key = std::array<int, 4>;
        std::optional<Key> leader[4], prior[4];
        for (size_t i = base; i < base+32; ++i) {
            CellOutput out;
            memcpy(&out, data + i*sizeof(out), sizeof(out));
            const Vector q = rows[i];
            require(out.echo == q, "cell echo");
            if (q[2] == 6) {
                require(out.scalar == q && out.paired == q && out.unit == q && out.fault == q, "inactive lane");
                continue;
            }
            ++active;
            const int x = int(q[0])-128, y = int(q[1])-128;
            bool follower = false;
            if (first+q[3]+1 < levels && (x & 255) && (y & 255)) {
                const Key key = {int(q[2]), int(q[3]), x >> 8, y >> 8};
                const int bucket = (key[2] & 1) + 2 * (key[3] & 1);
                follower = leader[bucket] == key || prior[bucket] == key;
                if (!leader[bucket]) leader[bucket] = key;
                prior[bucket] = key;
            }
            const auto expected = cell_reference(q, first, false);
            const auto damaged = follower ? cell_reference(q, first, true) : expected;
            require((expected != damaged) == follower, "discriminating cell witness");
            followers += follower;
            faults += out.fault != expected;
            errors += out.scalar != expected || out.paired != expected || out.unit != expected || out.fault != damaged;
        }
    }
    printf("first=%u active=%zu inactive=%zu followers=%zu faults=%zu errors=%zu\n",
           first, active, rows.size()-active, followers, faults, errors);
    require(active < rows.size() && (followers != 0) == (first+1 < levels), "cell coverage");
    probe.positions += active;
    probe.mismatches += errors;
}
