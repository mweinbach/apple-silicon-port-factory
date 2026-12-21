//! Minimal HLSL AST for SM 4/5 shader compilation.

use super::Span;

#[derive(Clone, Debug)]
pub(super) struct Module {
    pub items: Vec<Item>,
}

#[derive(Clone, Debug)]
pub(super) enum Item {
    Struct(StructDef),
    CBuffer(CBufferDef),
    Global(VarDecl),
    Function(FuncDef),
    Typedef { name: String, ty: TypeSpec, dims: Vec<Option<Expr>> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Qualifiers {
    pub is_static: bool,
    pub is_const: bool,
    pub is_uniform: bool,
    pub is_groupshared: bool,
    pub row_major: Option<bool>,
    pub interp: Interp,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Interp {
    pub nointerpolation: bool,
    pub noperspective: bool,
    pub centroid: bool,
    pub sample: bool,
}

impl Interp {
    pub(super) fn mode(self, is_float: bool) -> u32 {
        if !is_float || self.nointerpolation {
            return 1; // constant
        }
        match (self.noperspective, self.centroid, self.sample) {
            (false, false, false) => 2,
            (false, true, false) => 3,
            (true, false, false) => 4,
            (true, true, false) => 5,
            (false, _, true) => 6,
            (true, _, true) => 7,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ParamDir {
    In,
    Out,
    InOut,
}

#[derive(Clone, Debug)]
pub(super) struct TypeSpec {
    pub name: String,
    pub args: Vec<TypeArg>,
    pub quals: Qualifiers,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(super) enum TypeArg {
    Type(TypeSpec),
    Int(u32),
}

#[derive(Clone, Debug)]
pub(super) struct Binding {
    pub kind: BindingKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(super) enum BindingKind {
    Semantic(String),
    Register { prefix: char, index: u32, space: u32 },
    PackOffset { reg: u32, comp: u8 },
}

#[derive(Clone, Debug)]
pub(super) struct StructField {
    pub ty: TypeSpec,
    pub name: String,
    pub dims: Vec<Option<Expr>>,
    pub bindings: Vec<Binding>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(super) struct StructDef {
    pub name: String,
    pub fields: Vec<StructField>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(super) struct CBufferDef {
    pub name: String,
    pub bindings: Vec<Binding>,
    pub fields: Vec<StructField>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(super) struct VarDecl {
    pub ty: TypeSpec,
    pub name: String,
    pub dims: Vec<Option<Expr>>,
    pub bindings: Vec<Binding>,
    pub init: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(super) struct Attr {
    pub name: String,
    pub args: Vec<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(super) struct Param {
    pub dir: ParamDir,
    pub gs_prim: Option<u32>,
    pub ty: TypeSpec,
    pub name: String,
    pub dims: Vec<Option<Expr>>,
    pub bindings: Vec<Binding>,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(super) struct FuncDef {
    pub attrs: Vec<Attr>,
    pub ret: TypeSpec,
    pub name: String,
    pub params: Vec<Param>,
    pub ret_bindings: Vec<Binding>,
    pub body: Option<Vec<Stmt>>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(super) enum Stmt {
    Block(Vec<Stmt>),
    Vars(Vec<VarDecl>),
    Expr(Expr),
    If { cond: Expr, then_br: Box<Stmt>, else_br: Option<Box<Stmt>>, span: Span },
    While { cond: Expr, body: Box<Stmt>, span: Span },
    DoWhile { body: Box<Stmt>, cond: Expr, span: Span },
    For { init: Option<Box<Stmt>>, cond: Option<Expr>, step: Option<Expr>, body: Box<Stmt>, span: Span },
    Switch { expr: Expr, cases: Vec<SwitchCase>, span: Span },
    Break(Span),
    Continue(Span),
    Return(Option<Expr>, Span),
    Discard(Span),
    Empty,
}

#[derive(Clone, Debug)]
pub(super) struct SwitchCase {
    pub label: Option<Expr>,
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnOp {
    Plus,
    Neg,
    Not,
    BitNot,
    PreInc,
    PreDec,
    PostInc,
    PostDec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    LogAnd,
    LogOr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Comma,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Clone, Debug)]
pub(super) struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub(super) enum ExprKind {
    Int(i64),
    Uint(u64),
    Float(f64),
    Bool(bool),
    Str(String),
    Ident(String),
    InitList(Vec<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Assign(AssignOp, Box<Expr>, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Cast(TypeSpec, Box<Expr>),
    Call { callee: String, args: Vec<Expr> },
    Method { obj: Box<Expr>, name: String, args: Vec<Expr> },
    Member { obj: Box<Expr>, name: String },
    Index { obj: Box<Expr>, index: Box<Expr> },
}
