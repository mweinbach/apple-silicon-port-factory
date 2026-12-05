//! Authored graphs with non-default descriptor numbers, non-square shapes,
//! asymmetric attributes and arithmetic not exercised by the public examples.
use super::fixtures::{inst, string};
use spirv::{Capability, Decoration, Op};
use std::collections::BTreeMap;

const BOOL: u32 = 1;
const I32: u32 = 2;
const I8: u32 = 3;
const I16: u32 = 4;
const TOSA: u32 = 5;
const TRUE: u32 = 6;
const FALSE: u32 = 7;
const IN_VAR: u32 = 8;
const OUT_VAR: u32 = 9;
const GRAPH: u32 = 10;
const ZERO: u32 = 11;
const INPUT: u32 = 12;
const SECOND_VAR: u32 = 13;

struct Graph {
    words: Vec<u32>,
    next: u32,
    types: BTreeMap<(u32, Vec<u32>), u32>,
}

impl Graph {
    fn new(two_outputs: bool) -> Self {
        let mut w = vec![spirv::MAGIC_NUMBER, 0x10600, 0, 0, 0];
        for cap in [
            Capability::Shader,
            Capability::TensorsARM,
            Capability::GraphARM,
            Capability::Int8,
            Capability::Int16,
        ] {
            inst(&mut w, Op::Capability, &[cap as u32]);
        }
        for ext in ["SPV_ARM_tensors", "SPV_ARM_graph"] {
            inst(&mut w, Op::Extension, &string(ext));
        }
        inst(
            &mut w,
            Op::ExtInstImport,
            &[vec![TOSA], string("TOSA.001000.1")].concat(),
        );
        inst(&mut w, Op::MemoryModel, &[0, 1]);
        let mut descriptors = vec![(IN_VAR, 4, 6), (OUT_VAR, 1, 3)];
        if two_outputs {
            descriptors.push((SECOND_VAR, 2, 8));
        }
        for (var, set, binding) in descriptors {
            inst(
                &mut w,
                Op::Decorate,
                &[var, Decoration::DescriptorSet as u32, set],
            );
            inst(
                &mut w,
                Op::Decorate,
                &[var, Decoration::Binding as u32, binding],
            );
        }
        inst(&mut w, Op::TypeBool, &[BOOL]);
        for (id, width) in [(I32, 32), (I8, 8), (I16, 16)] {
            inst(&mut w, Op::TypeInt, &[id, width, 0]);
        }
        inst(&mut w, Op::ConstantTrue, &[BOOL, TRUE]);
        inst(&mut w, Op::ConstantFalse, &[BOOL, FALSE]);
        inst(&mut w, Op::Constant, &[I32, ZERO, 0]);
        Self {
            words: w,
            next: 14,
            types: BTreeMap::new(),
        }
    }
    fn id(&mut self) -> u32 {
        let n = self.next;
        self.next += 1;
        n
    }
    fn scalar(&mut self, ty: u32, v: u32) -> u32 {
        let id = self.id();
        inst(&mut self.words, Op::Constant, &[ty, id, v]);
        id
    }
    fn composite(&mut self, ty: u32, el: u32, data: &[u32]) -> u32 {
        let mut args = vec![ty, self.id()];
        args.extend(data.iter().map(|&v| self.scalar(el, v)));
        inst(&mut self.words, Op::ConstantComposite, &args);
        args[1]
    }
    fn tensor(&mut self, el: u32, dims: &[u32]) -> u32 {
        let key = (el, dims.to_vec());
        if let Some(&id) = self.types.get(&key) {
            return id;
        }
        let rank = self.scalar(I32, dims.len() as u32);
        let array = self.id();
        inst(&mut self.words, Op::TypeArray, &[array, I32, rank]);
        let shape = self.composite(array, I32, dims);
        let id = self.id();
        inst(&mut self.words, Op::TypeTensorARM, &[id, el, rank, shape]);
        self.types.insert(key, id);
        id
    }
    fn attr(&mut self, el: u32, values: &[u32]) -> u32 {
        let ty = self.tensor(el, &[values.len() as u32]);
        self.composite(ty, el, values)
    }
    fn external(&mut self, ty: u32, id: u32) -> u32 {
        let value = self.id();
        inst(&mut self.words, Op::GraphConstantARM, &[ty, value, id]);
        value
    }
    fn begin(&mut self, input: u32, outputs: &[u32]) {
        let vars = &[IN_VAR, OUT_VAR, SECOND_VAR][..1 + outputs.len()];
        let types = [&[input][..], outputs].concat();
        for (&var, &ty) in vars.iter().zip(&types) {
            let ptr = self.id();
            inst(&mut self.words, Op::TypePointer, &[ptr, 0, ty]);
            inst(&mut self.words, Op::Variable, &[ptr, var, 0]);
        }
        let graph = self.id();
        inst(
            &mut self.words,
            Op::TypeGraphARM,
            &[&[graph, 1][..], &types].concat(),
        );
        inst(
            &mut self.words,
            Op::GraphEntryPointARM,
            &[vec![GRAPH], string("test_graph"), vars.to_vec()].concat(),
        );
        inst(&mut self.words, Op::GraphARM, &[graph, GRAPH]);
        inst(&mut self.words, Op::GraphInputARM, &[input, INPUT, ZERO]);
    }
    fn node(&mut self, ty: u32, n: u32, args: &[u32]) -> u32 {
        let id = self.id();
        inst(
            &mut self.words,
            Op::ExtInst,
            &[&[ty, id, TOSA, n], args].concat(),
        );
        id
    }
    fn finish(mut self, output: u32) -> Vec<u32> {
        inst(&mut self.words, Op::GraphSetOutputARM, &[output, ZERO]);
        inst(&mut self.words, Op::GraphEndARM, &[]);
        self.words[3] = self.next;
        self.words
    }
}

pub fn convolution() -> Vec<u32> {
    convolution_geometry([1, 0, 0, 1], [2, 1], [2, 2])
}

pub fn convolution_geometry(padding: [u32; 4], strides: [u32; 2], dilations: [u32; 2]) -> Vec<u32> {
    let mut g = Graph::new(false);
    let input = g.tensor(I8, &[2, 4, 5, 2]);
    let output = g.tensor(I32, &[2, 2, 4, 3]);
    let weights = g.tensor(I8, &[3, 2, 2, 2]);
    let bias = g.tensor(I32, &[1]);
    let w = g.external(weights, 17);
    let b = g.external(bias, 6);
    let pad = g.attr(I32, &padding);
    let stride = g.attr(I32, &strides);
    let dilation = g.attr(I32, &dilations);
    let iz = g.attr(I8, &[253]);
    let wz = g.attr(I8, &[2]);
    let acc = g.scalar(I32, 1);
    g.begin(input, &[output]);
    let result = g.node(
        output,
        2,
        &[pad, stride, dilation, acc, FALSE, INPUT, w, b, iz, wz],
    );
    g.finish(result)
}

pub fn rescale() -> Vec<u32> {
    rescale_parameters(&[1 << 30, 1 << 30, 3 << 29], &[32, 30, 31], 3)
}

pub fn rescale_parameters(multipliers: &[u32], shifts: &[u32], rounding: u32) -> Vec<u32> {
    let mut g = Graph::new(false);
    let input = g.tensor(I32, &[2, 3]);
    let mid = g.tensor(I16, &[2, 3]);
    let output = g.tensor(I8, &[2, 3]);
    let mul = g.attr(I32, multipliers);
    let shift = g.attr(I8, shifts);
    let iz = g.attr(I16, &[0]);
    let oz = g.attr(I8, &[3]);
    let mode = g.scalar(I32, rounding);
    g.begin(input, &[output]);
    let narrow = g.node(mid, 64, &[INPUT]);
    let result = g.node(
        output,
        65,
        &[TRUE, mode, TRUE, FALSE, FALSE, narrow, mul, shift, iz, oz],
    );
    g.finish(result)
}

pub fn widening() -> Vec<u32> {
    let mut g = Graph::new(true);
    let input = g.tensor(I8, &[256]);
    let wide = g.tensor(I16, &[256]);
    let output = g.tensor(I32, &[256]);
    let mul = g.attr(I16, &[3]);
    let shift = g.attr(I8, &[2]);
    let iz = g.attr(I16, &[0]);
    let oz = g.attr(I32, &[0]);
    let one = g.scalar(I32, 1);
    g.begin(input, &[output, wide]);
    let mid = g.node(wide, 64, &[INPUT]);
    let scaled = g.node(
        output,
        65,
        &[FALSE, one, FALSE, FALSE, FALSE, mid, mul, shift, iz, oz],
    );
    // A consumed intermediate is also the second graph output. Assign
    // outputs in reverse order to distinguish graph index from SSA order.
    inst(&mut g.words, Op::GraphSetOutputARM, &[mid, one]);
    g.finish(scaled)
}
