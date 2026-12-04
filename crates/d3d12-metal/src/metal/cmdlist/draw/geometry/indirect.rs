//! D3D11 Draw[Indexed]InstancedIndirect and D3D12 ExecuteIndirect use the
//! same object/mesh encoder as direct geometry draws. The existing mesh grid
//! expander copies GPU draw arguments, applies the count limit and predicate,
//! and makes a separate root image for every command with constant patches.
use super::{grid, CommandList, Dispatch, Draw};
use crate::metal::{
    encstats as stats,
    indirect::{self, IndirectLayout, TessGridParams, Work},
    passtiming as pt,
};
use dxil_metal::root_signature::RootParameterLayoutKind;
use objc2_metal::{MTL4ComputeCommandEncoder, MTLSize, MTLStages};

const ARGS_STRIDE: u32 = 32;
const GRID_STRIDE: u32 = 16;

impl CommandList {
    pub(in crate::metal::cmdlist) fn execute_indirect_geometry(
        &mut self,
        layout: &IndirectLayout,
        max_count: u32,
        args: u64,
        count: Option<u64>,
    ) -> Result<(), String> {
        let p = self
            .gfx
            .pso
            .clone()
            .ok_or("indirect geometry draw without a PSO")?;
        let emu = p.gs_emu.as_ref().ok_or("expected a geometry PSO")?;
        let (indexed, index_bytes) = if layout.work == Work::DrawIndexed {
            let (va, bytes, format) = self.gfx.ib.ok_or("missing geometry index view")?;
            let f = crate::topology::index_format(format)
                .ok_or_else(|| format!("index format {format}"))?;
            (Some((f.ir, va)), bytes)
        } else {
            (None, 0)
        };
        let grid = grid(emu, self.gfx.topology, p.strip_cut, 0, 1, indexed)?;
        if args == 0
            || count == Some(0)
            || (args | count.unwrap_or(0)) & 3 != 0
            || layout.stride & 3 != 0
            || layout.work_offset & 3 != 0
            || layout
                .work_offset
                .checked_add(layout.work.size())
                .is_none_or(|end| end > layout.stride)
        {
            return Err("invalid indirect geometry argument address or layout".into());
        }
        let (tlab_size, patches) = if layout.patches.is_empty() {
            (0, Vec::new())
        } else {
            let rs = self
                .gfx_root
                .rs
                .as_ref()
                .ok_or("indirect geometry constants require a root signature")?;
            if layout.patches.len() > indirect::MAX_PATCHES {
                return Err("too many indirect geometry root patches".into());
            }
            for patch in &layout.patches {
                let Some(RootParameterLayoutKind::Constants {
                    num_32bit_values, ..
                }) = rs
                    .layout()
                    .parameters
                    .get(patch.param as usize)
                    .map(|p| &p.kind)
                else {
                    return Err("indirect geometry supports root constant patches only".into());
                };
                let valid_source = match patch.src {
                    Some(off) => {
                        off & 3 == 0
                            && u64::from(off) + 4 * u64::from(patch.dwords)
                                <= u64::from(layout.work_offset)
                    }
                    None => patch.dwords == 1,
                };
                if !valid_source
                    || patch.dwords == 0
                    || patch
                        .dest_dword
                        .checked_add(patch.dwords)
                        .is_none_or(|n| n > *num_32bit_values)
                {
                    return Err("invalid indirect geometry root constant range".into());
                }
            }
            (rs.layout().size, layout.kernel_patches(rs.layout())?)
        };
        if !self.icb.icb_segs.is_empty() {
            self.flush_draw_batch(true);
        }
        self.pt_split();
        let root = self.flush_root(false)?;
        let ts = indirect::tlab_stride(tlab_size);
        let ring = self.ring.clone().ok_or("command list is not open")?;
        let (params, expansion_va, (info_va, prepare_va), vbs_va) = {
            let mut r = ring.lock().unwrap();
            let mut params = TessGridParams {
                args,
                count: count.unwrap_or(0),
                args_out: r.alloc(ARGS_STRIDE as usize * max_count as usize, 16)?.0,
                grid_out: r.alloc(GRID_STRIDE as usize * max_count as usize, 16)?.0,
                tlab_in: root,
                tlab_out: if patches.is_empty() {
                    0
                } else {
                    r.alloc(ts as usize * max_count as usize, 256)?.0
                },
                pred: self.predication.map_or(0, |pr| pr.gpu_va),
                pred_op: self.predication.map_or(0, |pr| pr.op),
                stride: layout.stride,
                max_count,
                work_offset: layout.work_offset,
                work_size: layout.work.size(),
                args_out_stride: ARGS_STRIDE,
                grid_out_stride: GRID_STRIDE,
                obj_tg_vtx_stride: grid.indirect_stride(),
                tlab_size,
                tlab_stride: ts,
                npatch: patches.len() as u32,
                ..Default::default()
            };
            params.patches[..patches.len()].copy_from_slice(&patches);
            (
                params,
                r.upload(params.bytes(), 256)?,
                grid.upload(&mut r, index_bytes, u32::MAX)?,
                self.geometry_vertices(emu, &mut r)?,
            )
        };
        let k = indirect::tess_grid_kernel()?;
        let e = self
            .compute()
            .ok_or("geometry grid expansion needs a compute encoder")?;
        self.pt_note_util(pt::synth::EI_EXPAND, 1);
        e.setComputePipelineState(k);
        self.compute_pso_bound = false;
        self.set_table_addr(expansion_va, 0);
        e.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize {
                width: (max_count as usize).div_ceil(64),
                height: 1,
                depth: 1,
            },
            MTLSize {
                width: 64,
                height: 1,
                depth: 1,
            },
        );
        self.note_stage_ran(MTLStages::Dispatch);
        stats::inc(&stats::c::ei_expand);
        self.produced(
            MTLStages::Dispatch,
            MTLStages::Vertex
                | MTLStages::Object
                | MTLStages::Mesh
                | MTLStages::Fragment
                | MTLStages::Dispatch,
        );

        for i in 0..u64::from(max_count) {
            if i != 0 && prepare_va.is_some() {
                // A single prefix allocation serves every command. Order the
                // preceding object reads before the next assembly writes, even
                // if a render pass split is needed for the fragment shader.
                self.produced(MTLStages::Object, MTLStages::Object);
            }
            self.encode_geometry(
                &p,
                &grid,
                Draw {
                    root: if patches.is_empty() {
                        root
                    } else {
                        params.tlab_out + i * u64::from(ts)
                    },
                    params_va: params.args_out + i * u64::from(ARGS_STRIDE),
                    info_va,
                    prepare_va,
                    vbs_va,
                    dispatch: Dispatch::Indirect {
                        grid_va: params.grid_out + i * u64::from(GRID_STRIDE),
                    },
                },
            )?;
        }
        stats::add(&stats::c::ei_draws, max_count.into());
        // ExecuteIndirect resets exactly the constants set by the signature.
        for patch in &layout.patches {
            self.gfx_root.set_constants(
                patch.param,
                patch.dest_dword,
                &vec![0; patch.dwords as usize],
            )?;
        }
        Ok(())
    }
}
