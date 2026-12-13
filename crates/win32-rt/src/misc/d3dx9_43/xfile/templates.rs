// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 include/rmxftmpl.x, include/d3dx9mesh.h and
// dlls/d3dxof/parsing.c. Copyright 2008 Christian Costa, 2009 David Adam,
// 2010 Tony Wasserka, 2011 Dylan Smith. See LICENSE-LGPL-2.1.
//! X templates describe packed records, including inline structures and
//! array dimensions that refer to earlier integer fields of the same record.

use super::lexer::{Input, Token, Tokens};
use super::{
    guid, Guid, Hr, E_OUTOFMEMORY, MAX_DEPTH, MAX_DIMENSIONS, MAX_FIELDS, MAX_TEMPLATES,
    PARSE_ERROR,
};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

#[derive(PartialEq, Eq)]
pub(super) enum Dimension {
    Fixed(u32),
    Field(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scalar {
    Unsigned(usize),
    Signed(usize),
    Real(usize),
    String,
}

pub(super) enum Type {
    Primitive(Scalar),
    Record(Arc<Schema>),
}

pub(super) struct Field {
    pub(super) value: Type,
    pub(super) dimensions: Vec<Dimension>,
    pub(super) counter: Option<usize>,
}

#[derive(PartialEq, Eq)]
enum Children {
    Closed,
    Open,
    Restricted(Vec<(Vec<u8>, Option<Guid>)>),
}

pub(super) struct Schema {
    pub(super) kind: Guid,
    pub(super) fields: Vec<Field>,
    pub(super) counters: usize,
    children: Children,
    depth: usize,
}

impl Schema {
    pub(super) fn accepts(&self, child: Guid, templates: &Templates) -> bool {
        match &self.children {
            Children::Closed => false,
            Children::Open => true,
            Children::Restricted(allowed) => allowed.iter().any(|(name, id)| {
                id.is_none_or(|id| id == child)
                    && templates.types.get(name).is_some_and(|t| t.kind == child)
            }),
        }
    }

    // A template's GUID must not let a differently shaped payload masquerade
    // as one of the standard records (in particular a STRING pointer).
    fn equivalent(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.children == other.children
            && self.fields.len() == other.fields.len()
            && self.fields.iter().zip(&other.fields).all(|(a, b)| {
                a.dimensions == b.dimensions
                    && a.counter == b.counter
                    && match (&a.value, &b.value) {
                        (Type::Primitive(a), Type::Primitive(b)) => a == b,
                        (Type::Record(a), Type::Record(b)) => a.kind == b.kind,
                        _ => false,
                    }
            })
    }
}

#[derive(Clone, Default)]
pub(super) struct Templates {
    types: HashMap<Vec<u8>, Arc<Schema>>,
    ids: HashMap<Guid, Vec<u8>>,
    member_count: usize,
}

impl Templates {
    pub(super) fn get(&self, name: &[u8]) -> Hr<Arc<Schema>> {
        self.types
            .get(&name.to_ascii_lowercase())
            .cloned()
            .ok_or(PARSE_ERROR)
    }

    fn member(&self, name: &[u8]) -> Hr<Type> {
        use Scalar::{Real, Signed, Unsigned};
        // Legacy indexColor is a case-sensitive predefined member type,
        // independent of any registered IndexedColor object template.
        if name == b"indexColor" {
            return Ok(Type::Record(Arc::new(Schema {
                kind: guid("1630b820-7842-11cf-8f52-0040333594a3"),
                fields: vec![
                    Field {
                        value: Type::Primitive(Unsigned(4)),
                        dimensions: vec![],
                        counter: None,
                    },
                    Field {
                        value: Type::Primitive(Real(4)),
                        dimensions: vec![Dimension::Fixed(4)],
                        counter: None,
                    },
                ],
                counters: 0,
                children: Children::Closed,
                depth: 1,
            })));
        }
        let scalar = match name.to_ascii_uppercase().as_slice() {
            b"DWORD" => Unsigned(4),
            b"WORD" => Unsigned(2),
            b"UCHAR" | b"BYTE" => Unsigned(1),
            b"CHAR" => Signed(1),
            b"SWORD" => Signed(2),
            b"SDWORD" => Signed(4),
            b"FLOAT" => Real(4),
            b"DOUBLE" => Real(8),
            b"STRING" => Scalar::String,
            _ => return self.get(name).map(Type::Record),
        };
        Ok(Type::Primitive(scalar))
    }

    fn install(&mut self, name: Vec<u8>, schema: Arc<Schema>) -> Hr<()> {
        if let Some(prev) = self.types.get(&name) {
            return if prev.equivalent(&schema) {
                Ok(())
            } else {
                Err(PARSE_ERROR)
            };
        }
        if self.types.len() >= MAX_TEMPLATES || self.ids.contains_key(&schema.kind) {
            return Err(PARSE_ERROR);
        }
        // Each restricted child has a separately retained name. Count
        // them across every RegisterTemplates call on this file too.
        let child_count = match &schema.children {
            Children::Restricted(choices) => choices.len(),
            _ => 0,
        };
        let members = self.member_count + schema.fields.len() + child_count;
        if members > 16_384 {
            return Err(PARSE_ERROR);
        }
        self.types.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.ids.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.member_count = members;
        self.ids.insert(schema.kind, name.clone());
        self.types.insert(name, schema);
        Ok(())
    }

    pub(super) fn merge(&mut self, other: &Self) -> Hr<()> {
        for (name, schema) in &other.types {
            self.install(name.clone(), schema.clone())?;
        }
        Ok(())
    }

    fn children(tokens: &mut Tokens<'_>) -> Hr<Children> {
        if !tokens.eat(b'[')? {
            return Ok(Children::Closed);
        }
        if tokens.eat(b'.')? {
            tokens.expect(b'.')?;
            tokens.expect(b'.')?;
            tokens.expect(b']')?;
            return Ok(Children::Open);
        }
        let mut options = Vec::new();
        loop {
            if options.len() >= MAX_FIELDS {
                return Err(PARSE_ERROR);
            }
            let name = tokens.word()?.to_ascii_lowercase();
            let id = if let Token::Guid(id) = tokens.peek()? {
                tokens.take()?;
                Some(id)
            } else {
                None
            };
            options.push((name, id));
            if tokens.eat(b']')? {
                return Ok(Children::Restricted(options));
            }
            tokens.expect(b',')?;
        }
    }

    pub(super) fn declaration(&mut self, tokens: &mut Tokens<'_>) -> Hr<()> {
        let name = tokens.word()?.to_ascii_lowercase();
        if name[0].is_ascii_digit() {
            return Err(PARSE_ERROR);
        }
        tokens.expect(b'{')?;
        let Token::Guid(kind) = tokens.take()? else {
            return Err(PARSE_ERROR);
        };
        let mut counters = 0;
        let mut depth = 1;
        let mut names = HashMap::new();
        let mut fields: Vec<Field> = Vec::new();
        while let Token::Word(_) = tokens.peek()? {
            if fields.len() >= MAX_FIELDS {
                return Err(PARSE_ERROR);
            }
            let ty = tokens.word()?;
            let array = ty.eq_ignore_ascii_case(b"array");
            let value = self.member(if array { tokens.word()? } else { ty })?;
            if let Type::Record(nested) = &value {
                depth = depth.max(nested.depth + 1);
                if depth > MAX_DEPTH {
                    return Err(PARSE_ERROR);
                }
            }
            // The XOF grammar permits unnamed primitive and inline
            // record members. An array always requires its own name.
            let field = if array || matches!(tokens.peek()?, Token::Word(_)) {
                Some(tokens.word()?)
            } else {
                None
            };
            let mut dimensions = Vec::new();
            if array {
                while tokens.eat(b'[')? {
                    if dimensions.len() >= MAX_DIMENSIONS {
                        return Err(PARSE_ERROR);
                    }
                    let count = match tokens.take()? {
                        Token::Integer(n) => {
                            Dimension::Fixed(u32::try_from(n).map_err(|_| PARSE_ERROR)?)
                        }
                        Token::Word(key) => {
                            let id: usize = *names.get(key).ok_or(PARSE_ERROR)?;
                            let prev = &mut fields[id];
                            if !prev.dimensions.is_empty()
                                || !matches!(prev.value, Type::Primitive(Scalar::Unsigned(_)))
                            {
                                return Err(PARSE_ERROR);
                            }
                            let slot = *prev.counter.get_or_insert_with(|| {
                                counters += 1;
                                counters - 1
                            });
                            Dimension::Field(slot)
                        }
                        _ => return Err(PARSE_ERROR),
                    };
                    dimensions.push(count);
                    tokens.expect(b']')?;
                }
                if dimensions.is_empty() {
                    return Err(PARSE_ERROR);
                }
            }
            tokens.expect(b';')?;
            if field.is_some_and(|name| names.insert(name, fields.len()).is_some()) {
                return Err(PARSE_ERROR);
            }
            fields.push(Field {
                value,
                dimensions,
                counter: None,
            });
        }
        let children = Self::children(tokens)?;
        tokens.expect(b'}')?;
        self.install(
            name,
            Arc::new(Schema {
                kind,
                fields,
                counters,
                children,
                depth,
            }),
        )
    }

    pub(super) fn register(&mut self, bytes: &[u8]) -> Hr<()> {
        let input = Input::open(bytes)?;
        let mut tokens = input.tokens();
        loop {
            match tokens.take()? {
                Token::Eof => return Ok(()),
                Token::Word(word) if word.eq_ignore_ascii_case(b"template") => {
                    self.declaration(&mut tokens)?
                }
                _ => return Err(PARSE_ERROR),
            }
        }
    }
}

pub(super) fn standard() -> Hr<&'static Arc<Templates>> {
    static STANDARD: OnceLock<Hr<Arc<Templates>>> = OnceLock::new();
    let result = STANDARD.get_or_init(|| {
        let mut registry = Templates::default();
        registry.register(STANDARD_TEXT)?;
        Ok(Arc::new(registry))
    });
    result.as_ref().map_err(|&e| e)
}

// Packed field definitions for D3DRM_XTEMPLATES, XSKINEXP_TEMPLATES,
// and XEXTENSIONS_TEMPLATES. Member names stay local to each definition.
// No external dictionary, COM runtime or file read is required.
const STANDARD_TEXT: &[u8] = br"xof 0303txt 0032
template Header { <3d82ab43-62da-11cf-ab39-0020af71e433> WORD major; WORD minor; DWORD flags; }
template Vector { <3d82ab5e-62da-11cf-ab39-0020af71e433> FLOAT x; FLOAT y; FLOAT z; }
template Coords2d { <f6f23f44-7686-11cf-8f52-0040333594a3> FLOAT u; FLOAT v; }
template Matrix4x4 { <f6f23f45-7686-11cf-8f52-0040333594a3> array FLOAT matrix[16]; }
template ColorRGBA { <35ff44e0-6c7c-11cf-8f52-0040333594a3> FLOAT red; FLOAT green; FLOAT blue; FLOAT alpha; }
template ColorRGB { <d3e16e81-7835-11cf-8f52-0040333594a3> FLOAT red; FLOAT green; FLOAT blue; }
template IndexedColor { <1630b820-7842-11cf-8f52-0040333594a3> DWORD index; ColorRGBA indexColor; }
template Boolean { <537da6a0-ca37-11d0-941c-0080c80cfa7b> DWORD truefalse; }
template Boolean2d { <4885ae63-78e8-11cf-8f52-0040333594a3> Boolean u; Boolean v; }
template MaterialWrap { <4885ae60-78e8-11cf-8f52-0040333594a3> Boolean u; Boolean v; }
template TextureFilename { <a42790e1-7810-11cf-8f52-0040333594a3> STRING filename; }
template Material { <3d82ab4d-62da-11cf-ab39-0020af71e433> ColorRGBA faceColor; FLOAT power; ColorRGB specularColor; ColorRGB emissiveColor; [...] }
template MeshFace { <3d82ab5f-62da-11cf-ab39-0020af71e433> DWORD nFaceVertexIndices; array DWORD faceVertexIndices[nFaceVertexIndices]; }
template MeshFaceWraps { <ed1ec5c0-c0a8-11d0-941c-0080c80cfa7b> DWORD nFaceWrapValues; array Boolean2d faceWrapValues[nFaceWrapValues]; }
template MeshTextureCoords { <f6f23f40-7686-11cf-8f52-0040333594a3> DWORD nTextureCoords; array Coords2d textureCoords[nTextureCoords]; }
template MeshMaterialList { <f6f23f42-7686-11cf-8f52-0040333594a3> DWORD nMaterials; DWORD nFaceIndexes; array DWORD faceIndexes[nFaceIndexes]; [ Material ] }
template MeshNormals { <f6f23f43-7686-11cf-8f52-0040333594a3> DWORD nNormals; array Vector normals[nNormals]; DWORD nFaceNormals; array MeshFace faceNormals[nFaceNormals]; }
template MeshVertexColors { <1630b821-7842-11cf-8f52-0040333594a3> DWORD nVertexColors; array IndexedColor vertexColors[nVertexColors]; }
template Mesh { <3d82ab44-62da-11cf-ab39-0020af71e433> DWORD nVertices; array Vector vertices[nVertices]; DWORD nFaces; array MeshFace faces[nFaces]; [...] }
template FrameTransformMatrix { <f6f23f41-7686-11cf-8f52-0040333594a3> Matrix4x4 frameMatrix; }
template Frame { <3d82ab46-62da-11cf-ab39-0020af71e433> [...] }
template FloatKeys { <10dd46a9-775b-11cf-8f52-0040333594a3> DWORD nValues; array FLOAT values[nValues]; }
template TimedFloatKeys { <f406b180-7b3b-11cf-8f52-0040333594a3> DWORD time; FloatKeys tfkeys; }
template AnimationKey { <10dd46a8-775b-11cf-8f52-0040333594a3> DWORD keyType; DWORD nKeys; array TimedFloatKeys keys[nKeys]; }
template AnimationOptions { <e2bf56c0-840f-11cf-8f52-0040333594a3> DWORD openclosed; DWORD positionquality; }
template Animation { <3d82ab4f-62da-11cf-ab39-0020af71e433> [...] }
template AnimationSet { <3d82ab50-62da-11cf-ab39-0020af71e433> [ Animation ] }
template InlineData { <3a23eea0-94b1-11d0-ab39-0020af71e433> [ BINARY ] }
template Url { <3a23eea1-94b1-11d0-ab39-0020af71e433> DWORD nUrls; array STRING urls[nUrls]; }
template ProgressiveMesh { <8a63c360-997d-11d0-941c-0080c80cfa7b> [ Url, InlineData ] }
template Guid { <a42790e0-7810-11cf-8f52-0040333594a3> DWORD data1; WORD data2; WORD data3; array UCHAR data4[8]; }
template StringProperty { <7f0f21e0-bfe1-11d1-82c0-00a0c9697271> STRING key; STRING value; }
template PropertyBag { <7f0f21e1-bfe1-11d1-82c0-00a0c9697271> [ StringProperty ] }
template ExternalVisual { <98116aa0-bdba-11d1-82c0-00a0c9697271> Guid guidExternalVisual; [...] }
template RightHanded { <7f5d5ea0-d53a-11d1-82c0-00a0c9697271> DWORD bRightHanded; }
template XSkinMeshHeader { <3cf169ce-ff7c-44ab-93c0-f78f62d172e2> WORD nMaxSkinWeightsPerVertex; WORD nMaxSkinWeightsPerFace; WORD nBones; }
template VertexDuplicationIndices { <b8d65549-d7c9-4995-89cf-53a9a8b031e3> DWORD nIndices; DWORD nOriginalVertices; array DWORD indices[nIndices]; }
template FaceAdjacency { <a64c844a-e282-4756-8b80-250cde04398c> DWORD nIndices; array DWORD indices[nIndices]; }
template SkinWeights { <6f0d123b-bad2-4167-a0d0-80224f25fabb> STRING transformNodeName; DWORD nWeights; array DWORD vertexIndices[nWeights]; array float weights[nWeights]; Matrix4x4 matrixOffset; }
template Patch { <a3eb5d44-fc22-429d-9afb-3221cb9719a6> DWORD nControlIndices; array DWORD controlIndices[nControlIndices]; }
template PatchMesh { <d02c95cc-edba-4305-9b5d-1820d7704bbf> DWORD nVertices; array Vector vertices[nVertices]; DWORD nPatches; array Patch patches[nPatches]; [...] }
template PatchMesh9 { <b9ec94e1-b9a6-4251-ba18-94893f02c0ea> DWORD Type; DWORD Degree; DWORD Basis; DWORD nVertices; array Vector vertices[nVertices]; DWORD nPatches; array Patch patches[nPatches]; [...] }
template EffectFloats { <f1cfe2b3-0de3-4e28-afa1-155a750a282d> DWORD nFloats; array float Floats[nFloats]; }
template EffectString { <d55b097e-bdb6-4c52-b03d-6051c89d0e42> STRING Value; }
template EffectDWord { <622c0ed0-956e-4da9-908a-2af94f3ce716> DWORD Value; }
template EffectParamFloats { <3014b9a0-62f5-478c-9b86-e4ac9f4e418b> STRING ParamName; DWORD nFloats; array float Floats[nFloats]; }
template EffectParamString { <1dbc4c88-94c1-46ee-9076-2c28818c9481> STRING ParamName; STRING Value; }
template EffectParamDWord { <e13963bc-ae51-4c5d-b00f-cfa3a9d97ce5> STRING ParamName; DWORD Value; }
template EffectInstance { <e331f7e4-0559-4cc2-8e99-1cec1657928f> STRING EffectFilename; [...] }
template AnimTicksPerSecond { <9e415a43-7ba6-4a73-8743-b73d47e88476> DWORD AnimTicksPerSecond; }
template CompressedAnimationSet { <7f9b00b3-f125-4890-876e-1c42bf697c4d> DWORD CompressedBlockSize; FLOAT TicksPerSec; DWORD PlaybackType; DWORD BufferLength; array DWORD CompressedData[BufferLength]; }
template FVFData { <b6e70a0e-8ef9-4e83-94ad-ecc8b0c04897> DWORD dwFVF; DWORD nDWords; array DWORD data[nDWords]; }
template VertexElement { <f752461c-1e23-48f6-b9f8-8350850f336f> DWORD Type; DWORD Method; DWORD Usage; DWORD UsageIndex; }
template DeclData { <bf22e553-292c-4781-9fea-62bd554bdd93> DWORD nElements; array VertexElement Elements[nElements]; DWORD nDWords; array DWORD data[nDWords]; }
template PMAttributeRange { <917e0427-c61e-4a14-9c64-afe65f9e9844> DWORD iFaceOffset; DWORD nFacesMin; DWORD nFacesMax; DWORD iVertexOffset; DWORD nVerticesMin; DWORD nVerticesMax; }
template PMVSplitRecord { <574ccc14-f0b3-4333-822d-93e8a8a08e4c> DWORD iFaceCLW; DWORD iVlrOffset; DWORD iCode; }
template PMInfo { <b6c3e656-ec8b-4b92-9b62-681659522947> DWORD nAttributes; array PMAttributeRange attributeRanges[nAttributes]; DWORD nMaxValence; DWORD nMinLogicalVertices; DWORD nMaxLogicalVertices; DWORD nVSplits; array PMVSplitRecord splitRecords[nVSplits]; DWORD nAttributeMispredicts; array DWORD attributeMispredicts[nAttributeMispredicts]; }
";
