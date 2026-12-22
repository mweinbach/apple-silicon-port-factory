//! Bus graph construction, auto-ducking, auxiliary routing, and frame mixing.

use super::voice::{advance, ms_to_samples, pull};
use super::{bus_gain, BusNode, DuckState, Fade, Pending, RenderScratch, Renderer, VState};
use crate::bnk::hirc::{ActionKind, HircBody};
use crate::engine::filter::ConnectionFilter;
use crate::engine::fx::FxInstance;
use crate::engine::math::{db_to_lin, FRAME, RATE};
use crate::engine::mixer::mix_channel;
use crate::engine::music::eval_clip_automations;
use crate::engine::params::{resolve_bus_chain, BusLink};
use crate::engine::speakers::{direct_matrix, LFE};
use std::collections::{HashMap, HashSet};

#[inline]
fn zero_planar(buf: &mut Vec<Vec<f32>>, ch: usize) -> &mut [Vec<f32>] {
    if buf.len() < ch {
        buf.resize_with(ch, || vec![0.0f32; FRAME]);
    }
    for c in &mut buf[..ch] {
        if c.len() != FRAME {
            c.resize(FRAME, 0.0);
        }
        c.fill(0.0);
    }
    &mut buf[..ch]
}

#[inline]
fn copy_planar<'a>(src: &[Vec<f32>], dst: &'a mut Vec<Vec<f32>>) -> &'a mut [Vec<f32>] {
    let ch = src.len();
    if dst.len() < ch {
        dst.resize_with(ch, || vec![0.0f32; FRAME]);
    }
    for (d, s) in dst[..ch].iter_mut().zip(src.iter()) {
        if d.len() != s.len() {
            d.resize(s.len(), 0.0);
        }
        d.copy_from_slice(s);
    }
    &mut dst[..ch]
}

impl<'p> Renderer<'p> {
    fn compute_bus_order(&mut self) {
        if !self.state.bus_order_dirty && self.state.voices.len() == self.state.bus_voices_seen {
            return;
        }
        self.state.bus_order_dirty = false;
        self.state.bus_voices_seen = self.state.voices.len();
        let mut seen: HashMap<u32, BusNode> = HashMap::new();
        let device = self.device_layout();
        let mut notes = vec![];
        let mut chains: Vec<Vec<BusLink>> = Vec::new();
        let mut extra_buses: HashSet<u32> = HashSet::new();
        for v in &self.state.voices {
            chains.push(v.params.buses.clone());
            for &(aux_id, _, _, _) in &v.params.user_aux_sends {
                extra_buses.insert(aux_id);
            }
            if v.params.use_game_aux {
                for &(aux_id, _) in &self.state.gs.game_aux_sends {
                    extra_buses.insert(aux_id);
                }
            }
        }
        // Keep buses with live stateful FX or recovering auto-ducking so pruning finished voices
        // does not truncate reverb tails or stall ducking recovery.
        if self.state.opts.bus_fx {
            for &(bus_id, _) in self.state.bus_fx_instances.keys() {
                extra_buses.insert(bus_id);
            }
        }
        for (&(src_bus_id, _), st) in &self.state.duck_states {
            if st.active || st.current_db != 0.0 {
                extra_buses.insert(src_bus_id);
            }
        }
        for bus_id in extra_buses {
            if let Ok(ch) = resolve_bus_chain(self.project, &self.state.gs, bus_id) {
                chains.push(ch);
            }
        }
        for buses in &chains {
            let n = buses.len();
            for (i, b) in buses.iter().enumerate() {
                if seen.contains_key(&b.id) {
                    continue;
                }
                let parent = buses.get(i + 1).map_or(0, |p| p.id);
                let layout = self.bus_layout(buses, i);
                let parent_layout = if parent == 0 {
                    device
                } else {
                    self.bus_layout(buses, i + 1)
                };
                if b.panner_type != 0 && (b.pan.0 != 0.0 || b.pan.1 != 0.0) {
                    notes.push(format!("bus_panner_type_{}", b.panner_type));
                }
                let (m, ns) = direct_matrix(layout, parent_layout, b.center_pct / 100.0);
                notes.extend(ns.iter().map(|s| format!("bus_{}", s)));
                let mix_node = b.mix_node(self.state.opts.bus_fx);
                // Per CAkBus::IsMixingBus + sub_1415ca360 / sub_1415c9610:
                // - Mixing nodes absorb `BusVolume`, `OutputBusVolume`, and `OutputBusLPF`/`HPF`
                //   of any immediately following pass-through ancestor buses up to the next mixing bus.
                // - Pass-through buses themselves do NOT apply gain or connection filters (their
                //   params were folded into their child voice or child mixing bus).
                let (out_vol_db, out_lpf, out_hpf) = if mix_node {
                    let mut ov = b.output_bus_volume_db;
                    let mut ol = b.out_lpf;
                    let mut oh = b.out_hpf;
                    for anc in &buses[i + 1..] {
                        if anc.mix_node(self.state.opts.bus_fx) {
                            break;
                        }
                        ov += anc.bus_volume_db + anc.output_bus_volume_db;
                        ol += anc.out_lpf;
                        oh += anc.out_hpf;
                    }
                    (ov, ol, oh)
                } else {
                    (0.0, 0.0, 0.0)
                };
                seen.insert(
                    b.id,
                    BusNode {
                        id: b.id,
                        parent,
                        parent_idx: None,
                        depth: n - 1 - i,
                        layout,
                        to_parent: m,
                        gain_db: b.bus_volume_db,
                        out_vol_db,
                        mix_node,
                        out_lpf,
                        out_hpf,
                        fx: b.fx.clone(),
                        ducks: b.ducks.clone(),
                        recovery_time_ms: b.recovery_time_ms,
                        max_duck_volume: b.max_duck_volume,
                    },
                );
            }
        }
        for n in notes {
            self.note(n);
        }
        let mut order: Vec<BusNode> = seen.into_values().collect();
        order.sort_by(|a, b| b.depth.cmp(&a.depth).then(a.id.cmp(&b.id)));
        self.state.bus_index.clear();
        for (i, bn) in order.iter().enumerate() {
            self.state.bus_index.insert(bn.id, i);
        }
        for (i, bn) in order.iter_mut().enumerate() {
            if bn.parent != 0 {
                bn.parent_idx = self.state.bus_index.get(&bn.parent).copied().filter(|&p| p != i);
            }
        }
        self.state.bus_order = order;
    }

    pub(super) fn active(&self) -> bool {
        self.state.pending.iter().any(|p| self.pending_keeps_alive(p))
            || self.state.voices.iter().any(|v| v.state != VState::Done)
    }

    /// AK launches a delayed action one buffer tick before the frame that contains its due
    /// sample (the same one-frame lead as the delayed play fade in `play_node`), and an event
    /// whose last voice has ended completes in the frame that runs its last pending action.
    /// So a pending Stop/Pause/Seek/... due in frame `k` keeps the render alive only through
    /// frame `k - 1` [V: oracle lengths of 1716566570 (Stop at 168000 -> 328 frames),
    /// 786641639 (67200 -> 131) and 3084055277 (110400 -> 215)]. Plays always keep it alive
    /// (they start voices). Their effect on playing voices is unchanged: the transition math
    /// (`Fade`) already gives 0 elapsed ticks in that lead frame.
    pub(super) fn pending_keeps_alive(&self, p: &Pending) -> bool {
        let is_play = self
            .project
            .action(p.action)
            .is_some_and(|o| matches!(&o.body, HircBody::Action(a) if a.kind == ActionKind::Play));
        is_play || p.at / FRAME as u64 > self.state.now / FRAME as u64
    }

    /// Render one frame into `out` (interleaved, `out_channels`).
    pub fn render_frame(&mut self, out: &mut Vec<f32>) -> Result<(), String> {
        // Retire any `Done` voices left over from a prior frame (or stopped between frames) so
        // callers looping on `render_frame()` without `prune_done_voices()` stay bounded by active
        // voices, while voices finishing *during* this frame remain inspectable after return.
        self.retire_done_voices();
        let f0 = self.state.now;
        let f1 = f0 + FRAME as u64;
        // actions due in this frame (sample-accurate scheduling inside the frame [A])
        while self.state.pending.front().is_some_and(|p| p.at < f1) {
            let p = self.state.pending.pop_front().unwrap();
            self.run_action(&p)?;
        }
        self.enforce_voice_limits_and_thresholds(f0, f1);
        self.compute_bus_order();
        let oc = self.state.opts.out_channels;
        let fma = self.state.opts.mixer_fma;
        let start_ramp = self.state.opts.start_ramp;
        let end_ramp = self.state.opts.end_ramp;
        let bus_fx_enabled = self.state.opts.bus_fx;

        let mut scratch = std::mem::take(&mut self.state.scratch);
        let RenderScratch {
            ref mut bus_buf,
            ref mut active_buses,
            ref mut vbuf_raw,
            ref mut vbuf_flt,
            ref mut sbuf,
            ref mut sends,
            ref mut master,
            ref mut meter_updates,
        } = scratch;

        let num_buses = self.state.bus_order.len();
        if bus_buf.len() < num_buses {
            bus_buf.resize_with(num_buses, Vec::new);
        }
        for (buf, bn) in bus_buf[..num_buses].iter_mut().zip(self.state.bus_order.iter()) {
            zero_planar(buf, bn.layout.channels);
        }
        active_buses.clear();
        active_buses.resize(num_buses, false);
        meter_updates.clear();

        let project = self.project;
        let state = &mut self.state;
        let bus_order = &state.bus_order;
        let bus_index = &state.bus_index;
        let gs = &state.gs;
        for v in state.voices.iter_mut() {
            if v.state == VState::Done || v.state == VState::Paused || v.start >= f1 {
                continue;
            }
            if let Some(s) = v.stop_at {
                if s <= f0 {
                    v.state = VState::Done;
                    continue;
                }
            }
            let offset = v.start.saturating_sub(f0) as usize;
            let ch = v.pcm.channels();
            if v.state == VState::Virtual {
                match v.params.virtual_queue_behavior {
                    1 => {
                        // FromElapsedTime: advance cursor silently without allocating or mixing
                        let produced = advance(v, FRAME - offset);
                        if produced < FRAME - offset || v.end.is_some_and(|e| e <= f1) {
                            v.state = VState::Done;
                        }
                    }
                    2 => {
                        // Resume: freeze cursor while virtual and extend planned end by elapsed virtual frame
                        if let Some(e) = v.end.as_mut() {
                            *e += (FRAME - offset) as u64;
                        }
                    }
                    _ => {
                        // FromBeginning: cursor will rewind to 0 on wake; extend planned end while virtual
                        if let Some(e) = v.end.as_mut() {
                            *e += (FRAME - offset) as u64;
                        }
                    }
                }
                continue;
            }
            v.state = VState::Playing;
            for b in &v.params.buses {
                if let Some(&bi) = bus_index.get(&b.id) {
                    active_buses[bi] = true;
                }
            }
            let raw = zero_planar(vbuf_raw, ch);
            let produced = pull(v, raw, offset, FRAME - offset);
            if !v.node_fx.is_empty() {
                let lfe_ch = (v.pcm.layout().mask & LFE != 0).then(|| ch.saturating_sub(1));
                for (_, fx_inst) in v.node_fx.iter_mut() {
                    if let Some(upd) = fx_inst.process(project, gs, raw, lfe_ch) {
                        meter_updates.push(upd);
                    }
                }
            }
            if !v.clip_automations.is_empty() {
                let (_, auto_lpf, auto_hpf) = eval_clip_automations(&v.clip_automations, v.clip_origin_sample, f1);
                if auto_lpf > 0.0 || auto_hpf > 0.0 {
                    let eff_lpf = (v.params.lpf + auto_lpf).max(v.ray_lpf).clamp(0.0, 100.0);
                    let eff_hpf = (v.params.hpf + auto_hpf).max(v.ray_hpf).clamp(0.0, 100.0);
                    match v.filter.as_mut() {
                        Some(flt) => flt.set_params(eff_lpf, eff_hpf, ch, RATE),
                        None => v.filter = Some(ConnectionFilter::new(eff_lpf, eff_hpf, ch, RATE)),
                    }
                }
            }
            let has_aux = !v.params.user_aux_sends.is_empty()
                || (v.params.use_game_aux && !gs.game_aux_sends.is_empty());
            let mut use_flt_buf = false;
            if let Some(flt) = v.filter.as_mut() {
                if has_aux {
                    let flt_slice = copy_planar(raw, vbuf_flt);
                    for (c, ch_buf) in flt_slice.iter_mut().enumerate() {
                        flt.process(c, ch_buf);
                    }
                    use_flt_buf = true;
                } else {
                    for (c, ch_buf) in raw.iter_mut().enumerate() {
                        flt.process(c, ch_buf);
                    }
                }
            }
            let dry_buf: &[Vec<f32>] = if use_flt_buf { &vbuf_flt[..ch] } else { raw };
            // the source also ends when its last sample lands exactly on the frame boundary: AK
            // flags NoMoreData with that full frame and releases the voice (no extra frame) [V:
            // oracle lengths, e.g. event 1664992110 ends at 2525*512]
            let finished = produced < FRAME - offset || v.end.is_some_and(|e| e <= f1);
            let env_f0 = Renderer::envelope(v, f0);
            let env_f1 = Renderer::envelope(v, f1);
            // natural end inside the frame: no ramp in the oracle (see `RenderOptions::end_ramp`)
            let nominal = v.base_lin * env_f1;
            let target = if finished && end_ramp { 0.0 } else { nominal };
            let prev = match v.prev_gain {
                Some(p) => p,
                None if start_ramp => 0.0,
                // first frame: the fade ratio's previous value (0 for a fade-in) [V: 3586369275
                // frame 0 ramps 0 -> interp(1/N)]
                None => v.base_lin * env_f0,
            };
            // pause: once the pause fade completed, hold
            if let Some((f, _, true)) = v.pause_fade {
                if f1 >= f.end() {
                    v.state = VState::Paused;
                    v.prev_gain = Some(0.0);
                }
            }
            let bus = v.params.buses.first().map_or(0, |b| b.id);
            if let Some(&bi) = bus_index.get(&bus) {
                let bb_ch = bus_order[bi].layout.channels;
                let bb = &mut bus_buf[bi][..bb_ch];
                // AkMixer: per (in, out) pair, gain ramps from prevMx*prevGain to nextMx*nextGain;
                // the matrix itself does not ramp (prev == next, ADVICE_A3 §2.1)
                for (ic, row) in v.matrix.iter().enumerate() {
                    for (o, &m) in row.iter().enumerate() {
                        if o < bb.len() {
                            mix_channel(&dry_buf[ic], &mut bb[o], m * prev, m * target, fma);
                        }
                    }
                }
            }
            // Route auxiliary sends (user-defined 0..3 and game-defined) to their AuxBus buffers
            if has_aux {
                let voice_pre_dry = db_to_lin(v.params.volume_db) * db_to_lin(v.params.makeup_db) * v.pcm.akd_gain();
                sends.clear();
                for &(aid, vol, lpf, hpf) in &v.params.user_aux_sends {
                    sends.push((aid, vol, lpf, hpf, false));
                }
                if v.params.use_game_aux {
                    for &(aid, env_vol) in &gs.game_aux_sends {
                        sends.push((
                            aid,
                            env_vol + v.params.game_aux_volume_db,
                            v.params.game_aux_lpf,
                            v.params.game_aux_hpf,
                            true,
                        ));
                    }
                }
                let aux_raw: &[Vec<f32>] = raw;
                for &(aux_id, send_vol_db, send_lpf, send_hpf, is_game) in sends.iter() {
                    let Some(&ai) = bus_index.get(&aux_id) else { continue };
                    active_buses[ai] = true;
                    let abuf_ch = bus_order[ai].layout.channels;
                    let abuf = &mut bus_buf[ai][..abuf_ch];
                    let ray_aux = if is_game { v.ray_game_aux } else { v.ray_user_aux };
                    let send_base = voice_pre_dry * db_to_lin(send_vol_db) * ray_aux;
                    let send_nom = send_base * env_f1;
                    let send_tgt = if finished && end_ramp { 0.0 } else { send_nom };
                    let send_prv = match v.aux_prev_gain.get(&aux_id).copied() {
                        Some(p) => p,
                        None if start_ramp => 0.0,
                        None => send_base * env_f0,
                    };
                    let eff_lpf = send_lpf.max(v.ray_lpf).clamp(0.0, 100.0);
                    let eff_hpf = send_hpf.max(v.ray_hpf).clamp(0.0, 100.0);
                    let src_buf: &[Vec<f32>] = if eff_lpf > 0.0 || eff_hpf > 0.0 {
                        let s_slice = copy_planar(aux_raw, sbuf);
                        let flt = v
                            .aux_filters
                            .entry(aux_id)
                            .or_insert_with(|| ConnectionFilter::new(eff_lpf, eff_hpf, ch, RATE));
                        for (c, ch_buf) in s_slice.iter_mut().enumerate() {
                            flt.process(c, ch_buf);
                        }
                        s_slice
                    } else {
                        aux_raw
                    };
                    for (ic, row) in v.matrix.iter().enumerate() {
                        for (o, &m) in row.iter().enumerate() {
                            if o < abuf.len() {
                                mix_channel(&src_buf[ic], &mut abuf[o], m * send_prv, m * send_tgt, fma);
                            }
                        }
                    }
                    if v.state != VState::Paused {
                        v.aux_prev_gain.insert(aux_id, send_tgt);
                    }
                }
            }
            if v.state != VState::Paused {
                v.prev_gain = Some(target);
            }
            if finished || target == 0.0 && v.stop_at.is_some_and(|s| s <= f1) {
                v.state = VState::Done;
            }
            if v.fade_out.is_some_and(|(f, _)| f1 >= f.end()) {
                v.state = VState::Done;
            }
        }
        // Update bus auto-ducking states (`DuckInfo` on buses)
        for (bi, bn) in bus_order.iter().enumerate() {
            if bn.ducks.is_empty() {
                continue;
            }
            let is_active = active_buses[bi];
            for d in &bn.ducks {
                let st = state.duck_states.entry((bn.id, d.bus_id)).or_insert(DuckState {
                    active: false,
                    current_db: 0.0,
                    from_db: 0.0,
                    to_db: 0.0,
                    trans_start: 0,
                    trans_len: 0,
                    curve: d.fade_curve as u32,
                });
                if is_active && !st.active {
                    st.active = true;
                    st.from_db = st.current_db;
                    st.to_db = d.duck_volume;
                    st.trans_start = f0;
                    st.trans_len = ms_to_samples(d.fade_out_ms.max(0) as f32);
                    st.curve = d.fade_curve as u32;
                } else if !is_active && st.active {
                    st.active = false;
                    st.from_db = st.current_db;
                    st.to_db = 0.0;
                    st.trans_start = f0 + ms_to_samples(bn.recovery_time_ms.max(0) as f32);
                    st.trans_len = ms_to_samples(d.fade_in_ms.max(0) as f32);
                    st.curve = d.fade_curve as u32;
                }
                if f1 <= st.trans_start {
                    st.current_db = st.from_db;
                } else if st.trans_len == 0 {
                    st.current_db = st.to_db;
                } else {
                    let fade = Fade {
                        start: st.trans_start,
                        len: st.trans_len,
                        curve: st.curve,
                    };
                    st.current_db = fade.value(st.from_db, st.to_db, f1);
                }
            }
        }
        // bus mix, children before parents: bus -> parent with direct-assignment matrix x bus volume
        let master_slice = zero_planar(master, oc);
        for (bi, bn) in bus_order.iter().enumerate() {
            let bch = bn.layout.channels;
            let buf = &mut bus_buf[bi][..bch];
            if bus_fx_enabled && !bn.fx.is_empty() {
                let lfe_ch = (bn.layout.mask & LFE != 0).then(|| bch.saturating_sub(1));
                for &(slot, fx_id, _) in &bn.fx {
                    let key = (bn.id, slot);
                    let needs_init = state
                        .bus_fx_instances
                        .get(&key)
                        .map_or(true, |inst| inst.fx_id != fx_id);
                    if needs_init {
                        if let Some(inst) = FxInstance::from_project(project, fx_id) {
                            state.bus_fx_instances.insert(key, inst);
                        }
                    }
                    if let Some(inst) = state.bus_fx_instances.get_mut(&key) {
                        if let Some(upd) = inst.process(project, gs, buf, lfe_ch) {
                            meter_updates.push(upd);
                        }
                    }
                }
            }
            if bn.out_lpf != 0.0 || bn.out_hpf != 0.0 {
                // the connection filters each bus channel before the gain/matrix mix
                // (`FUN_14163dbc0`: LPF, HPF, then MixOneInNChannels) [V]
                let f = state
                    .bus_filters
                    .entry(bn.id)
                    .or_insert_with(|| ConnectionFilter::new(bn.out_lpf, bn.out_hpf, bch, RATE));
                for (c, ch_buf) in buf.iter_mut().enumerate() {
                    f.process(c, ch_buf);
                }
            }
            let mut duck_db: f32 = state
                .duck_states
                .iter()
                .filter(|((_, target_id), _)| *target_id == bn.id)
                .map(|(_, st)| st.current_db)
                .sum();
            if duck_db != 0.0 && bn.max_duck_volume < 0.0 {
                duck_db = duck_db.max(bn.max_duck_volume);
            }
            let mut g = bus_gain(bn.gain_db, bn.out_vol_db, bn.mix_node, bn.parent == 0);
            if duck_db != 0.0 {
                g *= db_to_lin(duck_db);
            }
            let gp = *state.bus_prev_gain.entry(bn.id).or_insert(g);
            state.bus_prev_gain.insert(bn.id, g);
            if let Some(pidx) = bn.parent_idx {
                let pch = bus_order[pidx].layout.channels;
                let (src, dst): (&[Vec<f32>], &mut [Vec<f32>]) = if pidx > bi {
                    let (lo, hi) = bus_buf.split_at_mut(bi + 1);
                    (&lo[bi][..bch], &mut hi[pidx - (bi + 1)][..pch])
                } else {
                    let (lo, hi) = bus_buf.split_at_mut(bi);
                    (&hi[0][..bch], &mut lo[pidx][..pch])
                };
                for (ic, row) in bn.to_parent.iter().enumerate() {
                    for (o, &m) in row.iter().enumerate() {
                        if o < dst.len() {
                            mix_channel(&src[ic], &mut dst[o], m * gp, m * g, fma);
                        }
                    }
                }
            } else {
                let src = &bus_buf[bi][..bch];
                for (ic, row) in bn.to_parent.iter().enumerate() {
                    for (o, &m) in row.iter().enumerate() {
                        if o < master_slice.len() {
                            mix_channel(&src[ic], &mut master_slice[o], m * gp, m * g, fma);
                        }
                    }
                }
            }
        }
        let mut rtpc_changed = false;
        for &(param_id, val) in meter_updates.iter() {
            let prev = state.gs.params.get(&param_id).copied();
            if prev.map_or(true, |p| (p - val).abs() > 1e-4) {
                state.gs.set_rtpc(param_id, val);
                rtpc_changed = true;
            }
        }
        out.reserve(FRAME * oc);
        for n in 0..FRAME {
            for ch_buf in master_slice.iter() {
                out.push(ch_buf[n]);
            }
        }
        state.scratch = scratch;
        if rtpc_changed {
            self.refresh_voices_rtpc();
        }
        self.state.now = f1;
        Ok(())
    }

    /// Render until every voice has finished (or `max_seconds`).
    pub fn render(&mut self) -> Result<Vec<f32>, String> {
        let mut out = vec![];
        let horizon = self.horizon();
        while self.active() {
            if self.state.now >= horizon {
                self.note("truncated_at_max_seconds");
                break;
            }
            self.render_frame(&mut out)?;
            self.retire_done_voices();
        }
        for _ in 0..self.state.opts.tail_frames {
            self.render_frame(&mut out)?;
            self.retire_done_voices();
        }
        Ok(out)
    }
}
