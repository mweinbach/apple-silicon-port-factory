// Ported from Wine 11.23 dlls/windowscodecs/ (LGPL-2.1-or-later)
//! WIC ABI types, GUIDs, error codes, pixel format descriptors, and COM helpers.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]

use crate::com::{com_call_slot, guid, Guid};
use crate::types::*;
use std::ffi::c_void;

/// Maximum decoded/staging image buffer size (256 MiB) to guard against malformed dimensions.
pub const MAX_IMAGE_BYTES: usize = 256 * 1024 * 1024;
/// Maximum input stream size (256 MiB) for file/stream reads.
pub const MAX_STREAM_BYTES: usize = 256 * 1024 * 1024;

/// Checked `stride * height` capped at `MAX_IMAGE_BYTES` and `u32::MAX`.
#[inline]
pub fn checked_image_buf_len(stride: usize, height: usize) -> Result<usize, HRESULT> {
    let total = stride
        .checked_mul(height)
        .ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
    if total > MAX_IMAGE_BYTES || u32::try_from(total).is_err() {
        return Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
    }
    Ok(total)
}

// ============================================================================
// Standard COM / WIC HRESULT Error Codes
// ============================================================================

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
pub const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
pub const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
pub const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;

pub const WINCODEC_ERR_WRONGSTATE: HRESULT = 0x8898_2F04u32 as i32;
pub const WINCODEC_ERR_VALUEOUTOFRANGE: HRESULT = 0x8898_2F05u32 as i32;
pub const WINCODEC_ERR_UNKNOWNIMAGEFORMAT: HRESULT = 0x8898_2F07u32 as i32;
pub const WINCODEC_ERR_UNSUPPORTEDVERSION: HRESULT = 0x8898_2F0Bu32 as i32;
pub const WINCODEC_ERR_NOTINITIALIZED: HRESULT = 0x8898_2F0Cu32 as i32;
pub const WINCODEC_ERR_ALREADYLOCKED: HRESULT = 0x8898_2F0Du32 as i32;
pub const WINCODEC_ERR_PROPERTYNOTFOUND: HRESULT = 0x8898_2F40u32 as i32;
pub const WINCODEC_ERR_PROPERTYNOTSUPPORTED: HRESULT = 0x8898_2F41u32 as i32;
pub const WINCODEC_ERR_PROPERTYSIZE: HRESULT = 0x8898_2F42u32 as i32;
pub const WINCODEC_ERR_CODECPRESENT: HRESULT = 0x8898_2F43u32 as i32;
pub const WINCODEC_ERR_CODECNOTHUMBNAIL: HRESULT = 0x8898_2F44u32 as i32;
pub const WINCODEC_ERR_PALETTEUNAVAILABLE: HRESULT = 0x8898_2F45u32 as i32;
pub const WINCODEC_ERR_CODECTOOMANYSCANLINES: HRESULT = 0x8898_2F46u32 as i32;
pub const WINCODEC_ERR_INTERNALERROR: HRESULT = 0x8898_2F48u32 as i32;
pub const WINCODEC_ERR_SOURCERECTDOESNOTMATCHDIMENSIONS: HRESULT = 0x8898_2F49u32 as i32;
pub const WINCODEC_ERR_COMPONENTNOTFOUND: HRESULT = 0x8898_2F50u32 as i32;
pub const WINCODEC_ERR_IMAGESIZEOUTOFRANGE: HRESULT = 0x8898_2F51u32 as i32;
pub const WINCODEC_ERR_TOOMUCHMETADATA: HRESULT = 0x8898_2F52u32 as i32;
pub const WINCODEC_ERR_BADIMAGE: HRESULT = 0x8898_2F60u32 as i32;
pub const WINCODEC_ERR_BADHEADER: HRESULT = 0x8898_2F61u32 as i32;
pub const WINCODEC_ERR_FRAMEMISSING: HRESULT = 0x8898_2F62u32 as i32;
pub const WINCODEC_ERR_BADMETADATAHEADER: HRESULT = 0x8898_2F63u32 as i32;
pub const WINCODEC_ERR_BADSTREAMDATA: HRESULT = 0x8898_2F70u32 as i32;
pub const WINCODEC_ERR_STREAMWRITE: HRESULT = 0x8898_2F71u32 as i32;
pub const WINCODEC_ERR_STREAMREAD: HRESULT = 0x8898_2F72u32 as i32;
pub const WINCODEC_ERR_STREAMNOTAVAILABLE: HRESULT = 0x8898_2F73u32 as i32;
pub const WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT: HRESULT = 0x8898_2F80u32 as i32;
pub const WINCODEC_ERR_UNSUPPORTEDOPERATION: HRESULT = 0x8898_2F81u32 as i32;
pub const WINCODEC_ERR_INVALIDREGISTRATION: HRESULT = 0x8898_2F8Au32 as i32;
pub const WINCODEC_ERR_COMPONENTINITIALIZEFAILURE: HRESULT = 0x8898_2F8Bu32 as i32;
pub const WINCODEC_ERR_INSUFFICIENTBUFFER: HRESULT = 0x8898_2F8Cu32 as i32;
pub const WINCODEC_ERR_DUPLICATEMETADATAPRESENT: HRESULT = 0x8898_2F8Du32 as i32;
pub const WINCODEC_ERR_PROPERTYUNEXPECTEDTYPE: HRESULT = 0x8898_2F8Eu32 as i32;
pub const WINCODEC_ERR_UNEXPECTEDSIZE: HRESULT = 0x8898_2F8Fu32 as i32;
pub const WINCODEC_ERR_INVALIDQUERYREQUEST: HRESULT = 0x8898_2F90u32 as i32;
pub const WINCODEC_ERR_UNEXPECTEDMETADATATYPE: HRESULT = 0x8898_2F91u32 as i32;
pub const WINCODEC_ERR_REQUESTONLYVALIDATMETADATAROOT: HRESULT = 0x8898_2F92u32 as i32;
pub const WINCODEC_ERR_INVALIDQUERYCHARACTER: HRESULT = 0x8898_2F93u32 as i32;
pub const WINCODEC_ERR_WIN32ERROR: HRESULT = 0x8898_2F94u32 as i32;
pub const WINCODEC_ERR_INVALIDPROGRESSIVELEVEL: HRESULT = 0x8898_2F95u32 as i32;
pub const WINCODEC_ERR_INVALIDJPEGSCANINDEX: HRESULT = 0x8898_2F96u32 as i32;

#[inline]
pub const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        ((code & 0x0000_FFFF) | 0x8007_0000) as HRESULT
    }
}

pub const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;

// ============================================================================
// WIC Factory & Interface GUIDs
// ============================================================================

pub const CLSID_WICImagingFactory: Guid = guid("cacaf262-9370-4615-a13b-9f5539da4c0a");
pub const CLSID_WICImagingFactory1: Guid = CLSID_WICImagingFactory;
pub const CLSID_WICImagingFactory2: Guid = guid("317d06e8-5f24-433d-bdf7-79ce68d8abc2");

pub const IID_IEnumUnknown: Guid = guid("00000100-0000-0000-c000-000000000046");
pub const IID_IEnumString: Guid = guid("00000101-0000-0000-c000-000000000046");
pub const IID_IPropertyBag2: Guid = guid("22f55882-280b-11d0-a8a9-00a0c90c2004");

pub const IID_IWICColorContext: Guid = guid("3c613a02-34b2-44ea-9a7c-45aea9c6fd6d");
pub const IID_IWICBitmapSource: Guid = guid("00000120-a8f2-4877-ba0a-fd2b6645fb94");
pub const IID_IWICBitmapLock: Guid = guid("00000123-a8f2-4877-ba0a-fd2b6645fb94");
pub const IID_IWICBitmapFlipRotator: Guid = guid("5009834f-2d6a-41ce-9e1b-17c5aff7a782");
pub const IID_IWICBitmap: Guid = guid("00000121-a8f2-4877-ba0a-fd2b6645fb94");
pub const IID_IWICPalette: Guid = guid("00000040-a8f2-4877-ba0a-fd2b6645fb94");
pub const IID_IWICComponentInfo: Guid = guid("23bc3f0a-698b-4357-886b-f24d50671334");
pub const IID_IWICMetadataQueryReader: Guid = guid("30989668-e1c9-4597-b395-458eedb808df");
pub const IID_IWICMetadataQueryWriter: Guid = guid("a721791a-0def-4d06-bd91-2118bf1db10b");
pub const IID_IWICBitmapFrameDecode: Guid = guid("3b16811b-6a43-4ec9-a813-3d930c13b940");
pub const IID_IWICPixelFormatInfo: Guid = guid("e8eda601-3d48-431a-ab44-69059be88bbe");
pub const IID_IWICPixelFormatInfo2: Guid = guid("a9db33a2-af5f-43c7-b679-74f5984b5aa4");
pub const IID_IWICBitmapCodecInfo: Guid = guid("e87a44c4-b76e-4c47-8b09-298eb12a2714");
pub const IID_IWICBitmapDecoderInfo: Guid = guid("d8cd007f-d08f-4191-9bfc-236ea7f0e4b5");
pub const IID_IWICBitmapDecoder: Guid = guid("9edde9e7-8dee-47ea-99df-e6faf2ed44bf");
pub const IID_IWICBitmapFrameEncode: Guid = guid("00000105-a8f2-4877-ba0a-fd2b6645fb94");
pub const IID_IWICBitmapEncoderInfo: Guid = guid("94c9b4ee-a09f-4f92-8a1e-4a9bce7e76fb");
pub const IID_IWICBitmapEncoder: Guid = guid("00000103-a8f2-4877-ba0a-fd2b6645fb94");
pub const IID_IWICFormatConverter: Guid = guid("00000301-a8f2-4877-ba0a-fd2b6645fb94");
pub const IID_IWICFormatConverterInfo: Guid = guid("9f34fb65-13f4-4f15-bc57-3726b5e53d9f");
pub const IID_IWICStream: Guid = guid("135ff860-22b7-4ddf-b0f6-218f4f299a43");
pub const IID_IWICBitmapScaler: Guid = guid("00000302-a8f2-4877-ba0a-fd2b6645fb94");
pub const IID_IWICBitmapClipper: Guid = guid("e4fbcf03-223d-4e81-9333-d635556dd1b5");
pub const IID_IWICColorTransform: Guid = guid("b66f034f-d0e2-40ab-b436-6de39e321a94");
pub const IID_IWICFastMetadataEncoder: Guid = guid("b84e2c09-78c9-4ac4-8bd3-524ae1663a2f");
pub const IID_IWICImageEncoder: Guid = guid("04c75bf8-3ce1-473b-acc5-3cc4f5e94999");
pub const IID_IWICImagingFactory: Guid = guid("ec5ec8a9-c395-4314-9c77-54d7a935ff70");
pub const IID_IWICImagingFactory2: Guid = guid("7b816b45-1996-4476-b132-de9e247c8af0");
pub const IID_IWICComponentFactory: Guid = guid("412d0c3a-9650-44fa-af5b-dd2a06c8e8fb");
pub const IID_IWICDdsDecoder: Guid = guid("409cd537-8532-40cb-9774-e2feb2df4e9c");
pub const IID_IWICDdsEncoder: Guid = guid("5cacdb4c-407e-41b3-b936-d0f010cd6732");
pub const IID_IWICDdsFrameDecode: Guid = guid("3d4c0c61-18a4-41e4-bd80-481a4fc9f464");

// ============================================================================
// Codec, Container, Vendor, Category, and Metadata Format GUIDs
// ============================================================================

pub const CLSID_WICBmpDecoder: Guid = guid("6b462062-7cbf-400d-9fdb-813dd10f2778");
pub const CLSID_WICPngDecoder: Guid = guid("389ea17b-5078-4cde-b6ef-25c15175c751");
pub const CLSID_WICPngDecoder2: Guid = guid("e018945b-aa86-4008-9bd4-6777a1e40c11");
pub const CLSID_WICIcoDecoder: Guid = guid("c61bfcdf-2e0f-4aad-a8d7-e06bafebcdfe");
pub const CLSID_WICJpegDecoder: Guid = guid("9456a480-e88b-43ea-9e73-0b2d9b71b1ca");
pub const CLSID_WICGifDecoder: Guid = guid("381dda3c-9ce9-4834-a23e-1f98f8fc52be");
pub const CLSID_WICTiffDecoder: Guid = guid("b54e85d9-fe23-499f-8b88-6acea713752b");
pub const CLSID_WICWmpDecoder: Guid = guid("a26cec36-234c-4950-ae16-e34aace71d0d");
pub const CLSID_WICDdsDecoder: Guid = guid("9053699f-a341-429d-9e90-ee437cf80c73");

pub const CLSID_WICBmpEncoder: Guid = guid("69be8bb4-d66d-47c8-865a-ed1589433782");
pub const CLSID_WICPngEncoder: Guid = guid("27949969-876a-41d7-9447-568f6a35a4dc");
pub const CLSID_WICJpegEncoder: Guid = guid("1a34f5c1-4a5a-46dc-b644-1f4567e7a676");
pub const CLSID_WICGifEncoder: Guid = guid("114f5598-0b22-40a0-86a1-c83ea495adbd");
pub const CLSID_WICTiffEncoder: Guid = guid("0131be10-2001-4c5f-a9b0-cc88fab64ce8");
pub const CLSID_WICDdsEncoder: Guid = guid("a61dde94-66ce-4ac1-881b-71680588895e");

pub const CLSID_WICDefaultFormatConverter: Guid = guid("1a3f11dc-b514-4b17-8c5f-2154513852f1");

pub const GUID_ContainerFormatBmp: Guid = guid("0af1d87e-fcfe-4188-bdeb-a7906471cbe3");
pub const GUID_ContainerFormatPng: Guid = guid("1b7cfaf4-713f-473c-bbcd-6137425faeaf");
pub const GUID_ContainerFormatIco: Guid = guid("a3a860c4-338f-4c17-919a-fba4b5628f21");
pub const GUID_ContainerFormatJpeg: Guid = guid("19e4a5aa-5662-4fc5-a0c0-1758028e1057");
pub const GUID_ContainerFormatTiff: Guid = guid("163bcc30-e2e9-4f0b-961d-a3e9fdb788a3");
pub const GUID_ContainerFormatGif: Guid = guid("1f8a5601-7d4d-4cbd-9c82-1bc8d4eeb9a5");
pub const GUID_ContainerFormatWmp: Guid = guid("57a37caa-367a-4540-916b-f183c5093a4b");
pub const GUID_ContainerFormatDds: Guid = guid("9967cb95-2e85-4ac8-8ca2-83d7ccd425c9");

pub const GUID_VendorMicrosoft: Guid = guid("f0e749ca-edef-4589-a73a-ee0e626a2a2b");
pub const GUID_VendorMicrosoftBuiltIn: Guid = guid("257a30fd-06b6-462b-aea4-63f70b86e533");

pub const GUID_MetadataFormatUnknown: Guid = guid("a45e592f-9078-4a7c-adb5-4edc4fd61b1f");
pub const GUID_MetadataFormatIfd: Guid = guid("537396c6-2d8a-4bb6-9bf8-2f0a8e2a3adf");
pub const GUID_MetadataFormatSubIfd: Guid = guid("58a2e128-2db9-4e57-bb14-5177891ed331");
pub const GUID_MetadataFormatExif: Guid = guid("1c3c4f9d-b84a-467d-9493-36cfbd59ea57");
pub const GUID_MetadataFormatGps: Guid = guid("7134ab8a-9351-44ad-af62-448db6b502ec");
pub const GUID_MetadataFormatInterop: Guid = guid("ed686f8e-681f-4c8b-bd41-a8addbf6b3fc");
pub const GUID_MetadataFormatApp0: Guid = guid("79007028-268d-45d6-a3c2-354e6a504bc9");
pub const GUID_MetadataFormatApp1: Guid = guid("8fd3dfc3-f951-492b-817f-69c2e6d9a5b0");
pub const GUID_MetadataFormatApp13: Guid = guid("326556a2-f502-4354-9cc0-8e3f48eaf6b5");
pub const GUID_MetadataFormatIPTC: Guid = guid("4fab0914-e129-4087-a1d1-bc812d45a7b5");
pub const GUID_MetadataFormatIRB: Guid = guid("16100d66-8570-4bb9-b92d-fda4b23ece67");
pub const GUID_MetadataFormat8BIMIPTC: Guid = guid("0010568c-0852-4e6a-b191-5c33ac5b0430");
pub const GUID_MetadataFormat8BIMResolutionInfo: Guid = guid("739f305d-81db-43cb-ac5e-55013ef9f003");
pub const GUID_MetadataFormat8BIMIPTCDigest: Guid = guid("1ca32285-9ccd-4786-8bd8-79539db6a006");
pub const GUID_MetadataFormatXMP: Guid = guid("bb5acc38-f216-4cec-a6c5-5f6e739763a9");
pub const GUID_MetadataFormatThumbnail: Guid = guid("243dcee9-8703-40ee-8ef0-22a600b8058c");
pub const GUID_MetadataFormatChunktEXt: Guid = guid("568d8936-c0a9-4923-905d-df2b38238fbc");
pub const GUID_MetadataFormatXMPStruct: Guid = guid("22383cf1-ed17-4e2e-af17-d85b8f6b30d0");
pub const GUID_MetadataFormatXMPBag: Guid = guid("833cca5f-dcb7-4516-806f-6596ab26dce4");
pub const GUID_MetadataFormatXMPSeq: Guid = guid("63e8df02-eb6c-456c-a224-b25e794fd648");
pub const GUID_MetadataFormatXMPAlt: Guid = guid("7b08a675-91aa-481b-a798-4da94908613b");
pub const GUID_MetadataFormatLSD: Guid = guid("e256031e-6299-4929-b98d-5ac884afba92");
pub const GUID_MetadataFormatIMD: Guid = guid("bd2bb086-4d52-48dd-9677-db483e85ae8f");
pub const GUID_MetadataFormatGCE: Guid = guid("2a25cad8-deeb-4c69-a788-0ec2266dcafd");
pub const GUID_MetadataFormatAPE: Guid = guid("2e043dc2-c967-4e05-875e-618bf67e85c3");
pub const GUID_MetadataFormatJpegChrominance: Guid = guid("f73d0dcf-cec6-4f85-9b0e-1c3956b1bef7");
pub const GUID_MetadataFormatJpegLuminance: Guid = guid("86908007-edfc-4860-8d4b-4ee6e83e6058");
pub const GUID_MetadataFormatJpegComment: Guid = guid("220e5f33-afd3-474e-9d31-7d4fe730f557");
pub const GUID_MetadataFormatGifComment: Guid = guid("c4b6e0e0-cfb4-4ad3-ab33-9aad2355a34a");
pub const GUID_MetadataFormatChunkgAMA: Guid = guid("f00935a5-1d5d-4cd1-81b2-9324d7eca781");
pub const GUID_MetadataFormatChunkbKGD: Guid = guid("e14d3571-6b47-4dea-b60a-87ce0a78dfb7");
pub const GUID_MetadataFormatChunkiTXt: Guid = guid("c2bec729-0b68-4b77-aa0e-6295a6ac1814");
pub const GUID_MetadataFormatChunkcHRM: Guid = guid("9db3655b-2842-44b3-8067-12e9b375556a");
pub const GUID_MetadataFormatChunkhIST: Guid = guid("c59a82da-db74-48a4-bd6a-b69c4931ef95");
pub const GUID_MetadataFormatChunkiCCP: Guid = guid("eb4349ab-b685-450f-91b5-e802e892536c");
pub const GUID_MetadataFormatChunksRGB: Guid = guid("c115fd36-cc6f-4e3f-8363-524b87c6b0d9");
pub const GUID_MetadataFormatChunktIME: Guid = guid("6b00ae2d-e24b-460a-98b6-878bd03072fd");
pub const GUID_MetadataFormatDds: Guid = guid("4a064603-8c33-4e60-9c29-136231702d08");

// ============================================================================
// Pixel Format GUIDs
// ============================================================================

pub const GUID_WICPixelFormatDontCare: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc900");
pub const GUID_WICPixelFormatUndefined: Guid = GUID_WICPixelFormatDontCare;
pub const GUID_WICPixelFormat1bppIndexed: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc901");
pub const GUID_WICPixelFormat2bppIndexed: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc902");
pub const GUID_WICPixelFormat4bppIndexed: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc903");
pub const GUID_WICPixelFormat8bppIndexed: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc904");
pub const GUID_WICPixelFormatBlackWhite: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc905");
pub const GUID_WICPixelFormat2bppGray: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc906");
pub const GUID_WICPixelFormat4bppGray: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc907");
pub const GUID_WICPixelFormat8bppGray: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc908");
pub const GUID_WICPixelFormat16bppBGR555: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc909");
pub const GUID_WICPixelFormat16bppBGR565: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc90a");
pub const GUID_WICPixelFormat16bppGray: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc90b");
pub const GUID_WICPixelFormat24bppBGR: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc90c");
pub const GUID_WICPixelFormat24bppRGB: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc90d");
pub const GUID_WICPixelFormat32bppBGR: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc90e");
pub const GUID_WICPixelFormat32bppBGRA: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc90f");
pub const GUID_WICPixelFormat32bppPBGRA: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc910");
pub const GUID_WICPixelFormat32bppGrayFloat: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc911");
pub const GUID_WICPixelFormat32bppBGR101010: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc914");
pub const GUID_WICPixelFormat48bppRGB: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc915");
pub const GUID_WICPixelFormat64bppRGBA: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc916");
pub const GUID_WICPixelFormat64bppPRGBA: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc917");
pub const GUID_WICPixelFormat128bppRGBAFloat: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc919");
pub const GUID_WICPixelFormat128bppPRGBAFloat: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc91a");
pub const GUID_WICPixelFormat128bppRGBFloat: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc91b");
pub const GUID_WICPixelFormat32bppCMYK: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc91c");
pub const GUID_WICPixelFormat64bppCMYK: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc91f");
pub const GUID_WICPixelFormat64bppRGBAHalf: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc93a");
pub const GUID_WICPixelFormat48bppRGBHalf: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc93b");
pub const GUID_WICPixelFormat16bppGrayHalf: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc93e");
pub const GUID_WICPixelFormat8bppAlpha: Guid = guid("e6cd0116-eeba-4161-aa85-27dd9fb3a895");
pub const GUID_WICPixelFormat16bppBGRA5551: Guid = guid("05ec7c2b-f1e6-4961-ad46-e1cc810a87d2");
pub const GUID_WICPixelFormat32bppRGB: Guid = guid("d98c6b95-3efe-47d6-bb25-eb1748ab0cf1");
pub const GUID_WICPixelFormat32bppRGBA: Guid = guid("f5c7ad2d-6a8d-43dd-a7a8-a29935261ae9");
pub const GUID_WICPixelFormat32bppPRGBA: Guid = guid("3cc4a650-a527-4d37-a916-3142c7ebedba");
pub const GUID_WICPixelFormat48bppBGR: Guid = guid("e605a384-b468-46ce-bb2e-36f180e64313");
pub const GUID_WICPixelFormat64bppRGB: Guid = guid("a1182111-186d-4d42-bc6a-9c8303a8dff9");
pub const GUID_WICPixelFormat64bppBGRA: Guid = guid("1562ff7c-d352-46f9-979e-42976b792246");
pub const GUID_WICPixelFormat64bppPBGRA: Guid = guid("8c518e8e-a4ec-468b-ae70-c9a35a9c5530");
pub const GUID_WICPixelFormat96bppRGBFloat: Guid = guid("e3fed78f-e8db-4acf-84c1-e97f6136b327");
pub const GUID_WICPixelFormat32bppRGBA1010102: Guid = guid("25238d72-fcf9-4522-b514-5578e5ad55e0");
pub const GUID_WICPixelFormat32bppR10G10B10A2: Guid = guid("604e1bb5-8a3c-4b65-b11c-bc0b8dd75b7f");

// ============================================================================
// WIC Enumerations & Constants
// ============================================================================

pub const WICDecodeMetadataCacheOnDemand: u32 = 0;
pub const WICDecodeMetadataCacheOnLoad: u32 = 1;

pub const WICBitmapNoCache: u32 = 0;
pub const WICBitmapCacheOnDemand: u32 = 1;
pub const WICBitmapCacheOnLoad: u32 = 2;

pub const WICBitmapUseAlpha: u32 = 0;
pub const WICBitmapUsePremultipliedAlpha: u32 = 1;
pub const WICBitmapIgnoreAlpha: u32 = 2;

pub const WICBitmapDecoderCapabilitySameEncoder: u32 = 0x01;
pub const WICBitmapDecoderCapabilityCanDecodeAllImages: u32 = 0x02;
pub const WICBitmapDecoderCapabilityCanDecodeSomeImages: u32 = 0x04;
pub const WICBitmapDecoderCapabilityCanEnumerateMetadata: u32 = 0x08;
pub const WICBitmapDecoderCapabilityCanDecodeThumbnail: u32 = 0x10;

pub const WICBitmapInterpolationModeNearestNeighbor: u32 = 0;
pub const WICBitmapInterpolationModeLinear: u32 = 1;
pub const WICBitmapInterpolationModeCubic: u32 = 2;
pub const WICBitmapInterpolationModeFant: u32 = 3;

pub const WICBitmapLockRead: u32 = 1;
pub const WICBitmapLockWrite: u32 = 2;

pub const WICBitmapPaletteTypeCustom: u32 = 0;
pub const WICBitmapPaletteTypeMedianCut: u32 = 1;
pub const WICBitmapPaletteTypeFixedBW: u32 = 2;
pub const WICBitmapPaletteTypeFixedHalftone8: u32 = 3;
pub const WICBitmapPaletteTypeFixedHalftone27: u32 = 4;
pub const WICBitmapPaletteTypeFixedHalftone64: u32 = 5;
pub const WICBitmapPaletteTypeFixedHalftone125: u32 = 6;
pub const WICBitmapPaletteTypeFixedHalftone216: u32 = 7;
pub const WICBitmapPaletteTypeFixedHalftone252: u32 = 8;
pub const WICBitmapPaletteTypeFixedHalftone256: u32 = 9;
pub const WICBitmapPaletteTypeFixedGray4: u32 = 10;
pub const WICBitmapPaletteTypeFixedGray16: u32 = 11;
pub const WICBitmapPaletteTypeFixedGray256: u32 = 12;

pub const WICBitmapTransformRotate0: u32 = 0x00;
pub const WICBitmapTransformRotate90: u32 = 0x01;
pub const WICBitmapTransformRotate180: u32 = 0x02;
pub const WICBitmapTransformRotate270: u32 = 0x03;
pub const WICBitmapTransformFlipHorizontal: u32 = 0x08;
pub const WICBitmapTransformFlipVertical: u32 = 0x10;

pub const WICColorContextUninitialized: u32 = 0;
pub const WICColorContextProfile: u32 = 1;
pub const WICColorContextExifColorSpace: u32 = 2;

pub const WICDecoder: u32 = 0x01;
pub const WICEncoder: u32 = 0x02;
pub const WICPixelFormatConverter: u32 = 0x04;
pub const WICMetadataReader: u32 = 0x08;
pub const WICMetadataWriter: u32 = 0x10;
pub const WICPixelFormat: u32 = 0x20;

pub const WICComponentSigned: u32 = 0x01;
pub const WICComponentSafe: u32 = 0x04;

pub const WICPixelFormatNumericRepresentationUnspecified: u32 = 0;
pub const WICPixelFormatNumericRepresentationIndexed: u32 = 1;
pub const WICPixelFormatNumericRepresentationUnsignedInteger: u32 = 2;
pub const WICPixelFormatNumericRepresentationSignedInteger: u32 = 3;
pub const WICPixelFormatNumericRepresentationFixed: u32 = 4;
pub const WICPixelFormatNumericRepresentationFloat: u32 = 5;

pub const WICSectionAccessLevelRead: u32 = 0x01;
pub const WICSectionAccessLevelReadWrite: u32 = 0x03;

pub const WICDdsTexture1D: u32 = 0;
pub const WICDdsTexture2D: u32 = 1;
pub const WICDdsTexture3D: u32 = 2;
pub const WICDdsTextureCube: u32 = 3;

pub const WICDdsAlphaModeUnknown: u32 = 0;
pub const WICDdsAlphaModeStraight: u32 = 1;
pub const WICDdsAlphaModePremultiplied: u32 = 2;
pub const WICDdsAlphaModeOpaque: u32 = 3;
pub const WICDdsAlphaModeCustom: u32 = 4;

pub const STREAM_SEEK_SET: u32 = 0;
pub const STREAM_SEEK_CUR: u32 = 1;
pub const STREAM_SEEK_END: u32 = 2;

pub const STGTY_STREAM: u32 = 2;

// ============================================================================
// ABI Structs (Unaligned-Safe Access Recommended)
// ============================================================================

pub type WICColor = u32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WICRect {
    pub X: i32,
    pub Y: i32,
    pub Width: i32,
    pub Height: i32,
}
const _: () = assert!(std::mem::size_of::<WICRect>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct WICBitmapPattern {
    pub Position: u64,
    pub Length: u32,
    pub _pad0: u32,
    pub Pattern: *mut u8,
    pub Mask: *mut u8,
    pub EndOfStream: BOOL,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<WICBitmapPattern>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WICDdsParameters {
    pub Width: u32,
    pub Height: u32,
    pub Depth: u32,
    pub MipLevels: u32,
    pub ArraySize: u32,
    pub DxgiFormat: u32,
    pub Dimension: u32,
    pub AlphaMode: u32,
}
const _: () = assert!(std::mem::size_of::<WICDdsParameters>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WICDdsFormatInfo {
    pub DxgiFormat: u32,
    pub BytesPerBlock: u32,
    pub BlockWidth: u32,
    pub BlockHeight: u32,
}
const _: () = assert!(std::mem::size_of::<WICDdsFormatInfo>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct STATSTG {
    pub pwcsName: *mut u16,
    pub type_: u32,
    pub _pad0: u32,
    pub cbSize: u64,
    pub mtime: FILETIME,
    pub ctime: FILETIME,
    pub atime: FILETIME,
    pub grfMode: u32,
    pub grfLocksSupported: u32,
    pub clsid: Guid,
    pub grfStateBits: u32,
    pub reserved: u32,
}
const _: () = assert!(std::mem::size_of::<STATSTG>() == 80);

// ============================================================================
// Pixel Format Descriptor Table
// ============================================================================

pub struct PixelFormatDesc {
    pub guid: Guid,
    pub bpp: u32,
    pub channel_count: u32,
    pub masks: &'static [&'static [u8]],
    pub numeric_repr: u32,
    pub supports_transparency: bool,
    pub is_indexed: bool,
    pub friendly_name: &'static str,
}

static MASK_1: &[u8] = &[0x01];
static MASK_2: &[u8] = &[0x03];
static MASK_4: &[u8] = &[0x0F];
static MASK_8_0: &[u8] = &[0xFF];
static MASK_24_0: &[u8] = &[0xFF, 0x00, 0x00];
static MASK_24_1: &[u8] = &[0x00, 0xFF, 0x00];
static MASK_24_2: &[u8] = &[0x00, 0x00, 0xFF];
static MASK_32_0: &[u8] = &[0xFF, 0x00, 0x00, 0x00];
static MASK_32_1: &[u8] = &[0x00, 0xFF, 0x00, 0x00];
static MASK_32_2: &[u8] = &[0x00, 0x00, 0xFF, 0x00];
static MASK_32_3: &[u8] = &[0x00, 0x00, 0x00, 0xFF];
static MASK_32_ALL: &[u8] = &[0xFF, 0xFF, 0xFF, 0xFF];

static MASK_555_0: &[u8] = &[0x1F, 0x00];
static MASK_555_1: &[u8] = &[0xE0, 0x03];
static MASK_555_2: &[u8] = &[0x00, 0x7C];
static MASK_555_3: &[u8] = &[0x00, 0x80];
static MASK_565_1: &[u8] = &[0xE0, 0x07];
static MASK_565_2: &[u8] = &[0x00, 0xF8];

static MASK_16_0: &[u8] = &[0xFF, 0xFF];
static MASK_48_0: &[u8] = &[0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00];
static MASK_48_1: &[u8] = &[0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00];
static MASK_48_2: &[u8] = &[0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF];
static MASK_64_0: &[u8] = &[0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
static MASK_64_1: &[u8] = &[0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00];
static MASK_64_2: &[u8] = &[0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00];
static MASK_64_3: &[u8] = &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF];

static MASK_1010102_0: &[u8] = &[0xFF, 0x03, 0x00, 0x00];
static MASK_1010102_1: &[u8] = &[0x00, 0xFC, 0x0F, 0x00];
static MASK_1010102_2: &[u8] = &[0x00, 0x00, 0xF0, 0x3F];
static MASK_1010102_3: &[u8] = &[0x00, 0x00, 0x00, 0xC0];

static MASK_96_0: &[u8] = &[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0];
static MASK_96_1: &[u8] = &[0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];
static MASK_96_2: &[u8] = &[0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];

static MASK_128_0: &[u8] = &[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
static MASK_128_1: &[u8] = &[0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0];
static MASK_128_2: &[u8] = &[0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];
static MASK_128_3: &[u8] = &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];

static MASKS_1: &[&[u8]] = &[MASK_1];
static MASKS_2: &[&[u8]] = &[MASK_2];
static MASKS_4: &[&[u8]] = &[MASK_4];
static MASKS_8: &[&[u8]] = &[MASK_8_0];
static MASKS_16: &[&[u8]] = &[MASK_16_0];
static MASKS_555: &[&[u8]] = &[MASK_555_0, MASK_555_1, MASK_555_2];
static MASKS_565: &[&[u8]] = &[MASK_555_0, MASK_565_1, MASK_565_2];
static MASKS_5551: &[&[u8]] = &[MASK_555_0, MASK_555_1, MASK_555_2, MASK_555_3];
static MASKS_24: &[&[u8]] = &[MASK_24_0, MASK_24_1, MASK_24_2];
static MASKS_32_3CH: &[&[u8]] = &[MASK_32_0, MASK_32_1, MASK_32_2];
static MASKS_32_4CH: &[&[u8]] = &[MASK_32_0, MASK_32_1, MASK_32_2, MASK_32_3];
static MASKS_32_1CH: &[&[u8]] = &[MASK_32_ALL];
static MASKS_101010: &[&[u8]] = &[MASK_1010102_0, MASK_1010102_1, MASK_1010102_2];
static MASKS_1010102: &[&[u8]] = &[MASK_1010102_0, MASK_1010102_1, MASK_1010102_2, MASK_1010102_3];
static MASKS_48: &[&[u8]] = &[MASK_48_0, MASK_48_1, MASK_48_2];
static MASKS_64_3CH: &[&[u8]] = &[MASK_64_0, MASK_64_1, MASK_64_2];
static MASKS_64_4CH: &[&[u8]] = &[MASK_64_0, MASK_64_1, MASK_64_2, MASK_64_3];
static MASKS_96: &[&[u8]] = &[MASK_96_0, MASK_96_1, MASK_96_2];
static MASKS_128_3CH: &[&[u8]] = &[MASK_128_0, MASK_128_1, MASK_128_2];
static MASKS_128_4CH: &[&[u8]] = &[MASK_128_0, MASK_128_1, MASK_128_2, MASK_128_3];

pub static PIXEL_FORMATS: &[PixelFormatDesc] = &[
    PixelFormatDesc { guid: GUID_WICPixelFormat1bppIndexed, bpp: 1, channel_count: 1, masks: MASKS_1, numeric_repr: WICPixelFormatNumericRepresentationIndexed, supports_transparency: false, is_indexed: true, friendly_name: "1bpp Indexed" },
    PixelFormatDesc { guid: GUID_WICPixelFormat2bppIndexed, bpp: 2, channel_count: 1, masks: MASKS_2, numeric_repr: WICPixelFormatNumericRepresentationIndexed, supports_transparency: false, is_indexed: true, friendly_name: "2bpp Indexed" },
    PixelFormatDesc { guid: GUID_WICPixelFormat4bppIndexed, bpp: 4, channel_count: 1, masks: MASKS_4, numeric_repr: WICPixelFormatNumericRepresentationIndexed, supports_transparency: false, is_indexed: true, friendly_name: "4bpp Indexed" },
    PixelFormatDesc { guid: GUID_WICPixelFormat8bppIndexed, bpp: 8, channel_count: 1, masks: MASKS_8, numeric_repr: WICPixelFormatNumericRepresentationIndexed, supports_transparency: false, is_indexed: true, friendly_name: "8bpp Indexed" },
    PixelFormatDesc { guid: GUID_WICPixelFormatBlackWhite, bpp: 1, channel_count: 1, masks: MASKS_1, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "Black and White" },
    PixelFormatDesc { guid: GUID_WICPixelFormat2bppGray, bpp: 2, channel_count: 1, masks: MASKS_2, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "2bpp Grayscale" },
    PixelFormatDesc { guid: GUID_WICPixelFormat4bppGray, bpp: 4, channel_count: 1, masks: MASKS_4, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "4bpp Grayscale" },
    PixelFormatDesc { guid: GUID_WICPixelFormat8bppGray, bpp: 8, channel_count: 1, masks: MASKS_8, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "8bpp Grayscale" },
    PixelFormatDesc { guid: GUID_WICPixelFormat8bppAlpha, bpp: 8, channel_count: 1, masks: MASKS_8, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "8bpp Alpha" },
    PixelFormatDesc { guid: GUID_WICPixelFormat16bppGray, bpp: 16, channel_count: 1, masks: MASKS_16, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "16bpp Grayscale" },
    PixelFormatDesc { guid: GUID_WICPixelFormat16bppGrayHalf, bpp: 16, channel_count: 1, masks: MASKS_16, numeric_repr: WICPixelFormatNumericRepresentationFloat, supports_transparency: false, is_indexed: false, friendly_name: "16bpp GrayHalf" },
    PixelFormatDesc { guid: GUID_WICPixelFormat16bppBGR555, bpp: 16, channel_count: 3, masks: MASKS_555, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "16bpp BGR555" },
    PixelFormatDesc { guid: GUID_WICPixelFormat16bppBGR565, bpp: 16, channel_count: 3, masks: MASKS_565, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "16bpp BGR565" },
    PixelFormatDesc { guid: GUID_WICPixelFormat16bppBGRA5551, bpp: 16, channel_count: 4, masks: MASKS_5551, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "16bpp BGRA5551" },
    PixelFormatDesc { guid: GUID_WICPixelFormat24bppBGR, bpp: 24, channel_count: 3, masks: MASKS_24, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "24bpp BGR" },
    PixelFormatDesc { guid: GUID_WICPixelFormat24bppRGB, bpp: 24, channel_count: 3, masks: MASKS_24, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "24bpp RGB" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppBGR, bpp: 32, channel_count: 3, masks: MASKS_32_3CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "32bpp BGR" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppRGB, bpp: 32, channel_count: 3, masks: MASKS_32_3CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "32bpp RGB" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppBGRA, bpp: 32, channel_count: 4, masks: MASKS_32_4CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "32bpp BGRA" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppRGBA, bpp: 32, channel_count: 4, masks: MASKS_32_4CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "32bpp RGBA" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppPBGRA, bpp: 32, channel_count: 4, masks: MASKS_32_4CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "32bpp PBGRA" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppPRGBA, bpp: 32, channel_count: 4, masks: MASKS_32_4CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "32bpp PRGBA" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppGrayFloat, bpp: 32, channel_count: 1, masks: MASKS_32_1CH, numeric_repr: WICPixelFormatNumericRepresentationFloat, supports_transparency: false, is_indexed: false, friendly_name: "32bpp GrayFloat" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppBGR101010, bpp: 32, channel_count: 3, masks: MASKS_101010, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "32bpp BGR101010" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppRGBA1010102, bpp: 32, channel_count: 4, masks: MASKS_1010102, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "32bpp RGBA1010102" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppR10G10B10A2, bpp: 32, channel_count: 4, masks: MASKS_1010102, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "32bpp R10G10B10A2" },
    PixelFormatDesc { guid: GUID_WICPixelFormat32bppCMYK, bpp: 32, channel_count: 4, masks: MASKS_32_4CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "32bpp CMYK" },
    PixelFormatDesc { guid: GUID_WICPixelFormat48bppRGB, bpp: 48, channel_count: 3, masks: MASKS_48, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "48bpp RGB" },
    PixelFormatDesc { guid: GUID_WICPixelFormat48bppBGR, bpp: 48, channel_count: 3, masks: MASKS_48, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "48bpp BGR" },
    PixelFormatDesc { guid: GUID_WICPixelFormat48bppRGBHalf, bpp: 48, channel_count: 3, masks: MASKS_48, numeric_repr: WICPixelFormatNumericRepresentationFloat, supports_transparency: false, is_indexed: false, friendly_name: "48bpp RGBHalf" },
    PixelFormatDesc { guid: GUID_WICPixelFormat64bppRGB, bpp: 64, channel_count: 3, masks: MASKS_64_3CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "64bpp RGB" },
    PixelFormatDesc { guid: GUID_WICPixelFormat64bppRGBA, bpp: 64, channel_count: 4, masks: MASKS_64_4CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "64bpp RGBA" },
    PixelFormatDesc { guid: GUID_WICPixelFormat64bppBGRA, bpp: 64, channel_count: 4, masks: MASKS_64_4CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "64bpp BGRA" },
    PixelFormatDesc { guid: GUID_WICPixelFormat64bppPRGBA, bpp: 64, channel_count: 4, masks: MASKS_64_4CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "64bpp PRGBA" },
    PixelFormatDesc { guid: GUID_WICPixelFormat64bppPBGRA, bpp: 64, channel_count: 4, masks: MASKS_64_4CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: true, is_indexed: false, friendly_name: "64bpp PBGRA" },
    PixelFormatDesc { guid: GUID_WICPixelFormat64bppRGBAHalf, bpp: 64, channel_count: 4, masks: MASKS_64_4CH, numeric_repr: WICPixelFormatNumericRepresentationFloat, supports_transparency: true, is_indexed: false, friendly_name: "64bpp RGBAHalf" },
    PixelFormatDesc { guid: GUID_WICPixelFormat64bppCMYK, bpp: 64, channel_count: 4, masks: MASKS_64_4CH, numeric_repr: WICPixelFormatNumericRepresentationUnsignedInteger, supports_transparency: false, is_indexed: false, friendly_name: "64bpp CMYK" },
    PixelFormatDesc { guid: GUID_WICPixelFormat96bppRGBFloat, bpp: 96, channel_count: 3, masks: MASKS_96, numeric_repr: WICPixelFormatNumericRepresentationFloat, supports_transparency: false, is_indexed: false, friendly_name: "96bpp RGBFloat" },
    PixelFormatDesc { guid: GUID_WICPixelFormat128bppRGBAFloat, bpp: 128, channel_count: 4, masks: MASKS_128_4CH, numeric_repr: WICPixelFormatNumericRepresentationFloat, supports_transparency: true, is_indexed: false, friendly_name: "128bpp RGBAFloat" },
    PixelFormatDesc { guid: GUID_WICPixelFormat128bppPRGBAFloat, bpp: 128, channel_count: 4, masks: MASKS_128_4CH, numeric_repr: WICPixelFormatNumericRepresentationFloat, supports_transparency: true, is_indexed: false, friendly_name: "128bpp PRGBAFloat" },
    PixelFormatDesc { guid: GUID_WICPixelFormat128bppRGBFloat, bpp: 128, channel_count: 3, masks: MASKS_128_3CH, numeric_repr: WICPixelFormatNumericRepresentationFloat, supports_transparency: false, is_indexed: false, friendly_name: "128bpp RGBFloat" },
];

pub fn pixel_format_desc(fmt: &Guid) -> Option<&'static PixelFormatDesc> {
    PIXEL_FORMATS.iter().find(|d| d.guid == *fmt)
}

pub fn pixel_format_bpp(fmt: &Guid) -> Option<u32> {
    pixel_format_desc(fmt).map(|d| d.bpp)
}

/// Compute DWORD-aligned stride for `width` pixels at `bpp` bits per pixel.
pub fn aligned_stride(width: u32, bpp: u32) -> Option<u32> {
    let bits = (width as u64).checked_mul(bpp as u64)?;
    let bytes = bits.checked_add(31)? / 32 * 4;
    u32::try_from(bytes).ok()
}

/// Compute tight byte-aligned row size for `width` pixels at `bpp` bits per pixel.
pub fn packed_row_bytes(width: u32, bpp: u32) -> Option<u32> {
    let bits = (width as u64).checked_mul(bpp as u64)?;
    let bytes = bits.checked_add(7)? / 8;
    u32::try_from(bytes).ok()
}

// ============================================================================
// Shared Pixel Copying (supports sub-byte bpp and arbitrary subrects)
// ============================================================================

/// Copy pixels from a host buffer (`src_buf`, `src_stride` bytes/row) into a
/// guest buffer (`dst_buf`, `dst_stride` bytes/row, `dst_buf_size` bytes),
/// validating rectangle bounds, stride, and buffer capacity.
pub unsafe fn copy_pixels(
    bpp: u32,
    src_buf: *const u8,
    src_width: u32,
    src_height: u32,
    src_stride: usize,
    prc: *const WICRect,
    dst_stride: u32,
    dst_buf_size: u32,
    dst_buf: *mut u8,
) -> HRESULT {
    if dst_buf.is_null() {
        return E_INVALIDARG;
    }
    let rc = if prc.is_null() {
        WICRect {
            X: 0,
            Y: 0,
            Width: src_width as i32,
            Height: src_height as i32,
        }
    } else {
        std::ptr::read_unaligned(prc)
    };
    if rc.X < 0 || rc.Y < 0 || rc.Width < 0 || rc.Height < 0 {
        return E_INVALIDARG;
    }
    let x = rc.X as u32;
    let y = rc.Y as u32;
    let w = rc.Width as u32;
    let h = rc.Height as u32;
    if x.checked_add(w).is_none_or(|e| e > src_width)
        || y.checked_add(h).is_none_or(|e| e > src_height)
    {
        return E_INVALIDARG;
    }
    let Some(bytes_per_row) = packed_row_bytes(w, bpp) else {
        return E_INVALIDARG;
    };
    if dst_stride < bytes_per_row {
        return E_INVALIDARG;
    }
    if h == 0 || w == 0 {
        return S_OK;
    }
    let Some(min_size) = (dst_stride as u64)
        .checked_mul((h - 1) as u64)
        .and_then(|v| v.checked_add(bytes_per_row as u64))
    else {
        return E_INVALIDARG;
    };
    if (dst_buf_size as u64) < min_size {
        return WINCODEC_ERR_INSUFFICIENTBUFFER;
    }
    if src_buf.is_null() {
        return E_FAIL;
    }

    let bit_offset = ((x as u64) * (bpp as u64)) % 8;
    let byte_offset = (((x as u64) * (bpp as u64)) / 8) as usize;
    let row_bytes = bytes_per_row as usize;
    let dst_s = dst_stride as usize;

    if bit_offset == 0 {
        for row in 0..(h as usize) {
            let src_ptr = src_buf.add((y as usize + row) * src_stride + byte_offset);
            let dst_ptr = dst_buf.add(row * dst_s);
            std::ptr::copy_nonoverlapping(src_ptr, dst_ptr, row_bytes);
        }
    } else {
        let shift = bit_offset as u32;
        let inv_shift = 8 - shift;
        let total_bits = (w as usize) * (bpp as usize);
        let rem_bits = total_bits % 8;
        for row in 0..(h as usize) {
            let src_row = src_buf.add((y as usize + row) * src_stride + byte_offset);
            let dst_row = dst_buf.add(row * dst_s);
            for i in 0..row_bytes {
                let b0 = std::ptr::read_unaligned(src_row.add(i));
                let has_next = (bit_offset as usize) + total_bits > (i + 1) * 8;
                let b1 = if has_next {
                    std::ptr::read_unaligned(src_row.add(i + 1))
                } else {
                    0
                };
                let mut v = (b0 << shift) | (b1 >> inv_shift);
                if i + 1 == row_bytes && rem_bits != 0 {
                    let mask = !((1u8 << (8 - rem_bits)) - 1);
                    v &= mask;
                }
                std::ptr::write_unaligned(dst_row.add(i), v);
            }
        }
    }
    S_OK
}

// ============================================================================
// UTF-16 Buffer Output Helpers (WIC Convention: includes NUL in actual length)
// ============================================================================

/// Write a UTF-16 string following WIC `GetFriendlyName` / `GetAuthor` / etc. conventions:
/// - `pcch_actual` receives `utf16_len + 1` (including trailing NUL).
/// - If `buf` is null or `cch == 0`, only writes `*pcch_actual` and returns `S_OK`.
/// - If `cch < actual`, returns `WINCODEC_ERR_INSUFFICIENTBUFFER`.
pub unsafe fn write_wic_string(
    s: &str,
    cch: u32,
    buf: *mut u16,
    pcch_actual: *mut u32,
) -> HRESULT {
    if pcch_actual.is_null() {
        return E_INVALIDARG;
    }
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let needed = wide.len() as u32;
    std::ptr::write_unaligned(pcch_actual, needed);
    if buf.is_null() || cch == 0 {
        return S_OK;
    }
    if cch < needed {
        return WINCODEC_ERR_INSUFFICIENTBUFFER;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, buf as *mut u8, wide.len() * 2);
    S_OK
}

// ============================================================================
// COM IStream & IWICBitmapSource Guest/Host Dispatch Helpers
// ============================================================================

/// Seek an arbitrary COM `IStream` (slot 5).
pub unsafe fn istream_seek(
    stream: *mut c_void,
    offset: i64,
    origin: u32,
    new_pos: Option<&mut u64>,
) -> HRESULT {
    let mut pos = 0u64;
    let hr = com_call_slot(
        stream,
        5,
        offset as u64,
        origin as u64,
        &mut pos as *mut u64 as u64,
    );
    if hr >= 0 {
        if let Some(p) = new_pos {
            *p = pos;
        }
    }
    hr
}

/// Read up to `buf.len()` bytes from an arbitrary COM `IStream` (slot 3).
pub unsafe fn istream_read(stream: *mut c_void, buf: &mut [u8]) -> Result<usize, HRESULT> {
    let mut bytes_read = 0u32;
    let hr = com_call_slot(
        stream,
        3,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
        &mut bytes_read as *mut u32 as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    Ok((bytes_read as usize).min(buf.len()))
}

/// Write `data` to an arbitrary COM `IStream` (slot 4).
pub unsafe fn istream_write_all(stream: *mut c_void, data: &[u8]) -> HRESULT {
    let mut written_total = 0usize;
    while written_total < data.len() {
        let chunk = &data[written_total..];
        let to_write = chunk.len().min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        let hr = com_call_slot(
            stream,
            4,
            chunk.as_ptr() as u64,
            to_write as u64,
            &mut written as *mut u32 as u64,
        );
        if hr < 0 {
            return hr;
        }
        if written == 0 {
            return WINCODEC_ERR_STREAMWRITE;
        }
        written_total += written as usize;
    }
    S_OK
}

/// Query stream size via `IStream::Stat` (slot 12), falling back to seek-to-end.
pub unsafe fn istream_size(stream: *mut c_void) -> Result<u64, HRESULT> {
    let mut stat = STATSTG::default();
    let hr = com_call_slot(stream, 12, &mut stat as *mut STATSTG as u64, 1 /* STATFLAG_NONAME */, 0);
    if hr >= 0 {
        return Ok(stat.cbSize);
    }
    let mut saved = 0u64;
    let hr = istream_seek(stream, 0, STREAM_SEEK_CUR, Some(&mut saved));
    if hr < 0 {
        return Err(hr);
    }
    let mut end = 0u64;
    let hr = istream_seek(stream, 0, STREAM_SEEK_END, Some(&mut end));
    let _ = istream_seek(stream, saved as i64, STREAM_SEEK_SET, None);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(end)
    }
}

/// Read the entire contents of an `IStream` from offset 0 (capped at 256 MiB for safety).
pub unsafe fn istream_read_all(stream: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    const MAX_STREAM_BYTES: usize = 256 * 1024 * 1024;
    if stream.is_null() {
        return Err(E_INVALIDARG);
    }
    let hr = istream_seek(stream, 0, STREAM_SEEK_SET, None);
    if hr < 0 {
        return Err(hr);
    }
    let mut out = Vec::new();
    if let Ok(sz) = istream_size(stream) {
        if sz as usize > MAX_STREAM_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        out.reserve(sz as usize);
    }
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = istream_read(stream, &mut chunk)?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > MAX_STREAM_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

/// Invoke `IWICBitmapSource::GetSize` (slot 3).
pub unsafe fn source_get_size(src: *mut c_void) -> Result<(u32, u32), HRESULT> {
    let (mut w, mut h) = (0u32, 0u32);
    let hr = com_call_slot(
        src,
        3,
        &mut w as *mut u32 as u64,
        &mut h as *mut u32 as u64,
        0,
    );
    if hr < 0 { Err(hr) } else { Ok((w, h)) }
}

/// Invoke `IWICBitmapSource::GetPixelFormat` (slot 4).
pub unsafe fn source_get_pixel_format(src: *mut c_void) -> Result<Guid, HRESULT> {
    let mut fmt = Guid::ZERO;
    let hr = com_call_slot(src, 4, &mut fmt as *mut Guid as u64, 0, 0);
    if hr < 0 { Err(hr) } else { Ok(fmt) }
}

/// Invoke `IWICBitmapSource::GetResolution` (slot 5).
pub unsafe fn source_get_resolution(src: *mut c_void) -> Result<(f64, f64), HRESULT> {
    let (mut dx, mut dy) = (96.0f64, 96.0f64);
    let hr = com_call_slot(
        src,
        5,
        &mut dx as *mut f64 as u64,
        &mut dy as *mut f64 as u64,
        0,
    );
    if hr < 0 { Err(hr) } else { Ok((dx, dy)) }
}

/// Invoke `IWICBitmapSource::CopyPalette` (slot 6).
pub unsafe fn source_copy_palette(src: *mut c_void, pal: *mut c_void) -> HRESULT {
    com_call_slot(src, 6, pal as u64, 0, 0)
}

/// Invoke `IWICBitmapSource::CopyPixels` (slot 7).
pub unsafe fn source_copy_pixels(
    src: *mut c_void,
    prc: *const WICRect,
    stride: u32,
    buf_size: u32,
    buf: *mut u8,
) -> HRESULT {
    if src.is_null() {
        return E_POINTER;
    }
    let vtbl = std::ptr::read_unaligned(src as *const *const usize);
    if vtbl.is_null() {
        return E_POINTER;
    }
    let method = std::ptr::read_unaligned(vtbl.add(7));
    if method == 0 {
        return E_NOTIMPL;
    }
    crate::call_guest8(
        method,
        src as u64,
        prc as u64,
        stride as u64,
        buf_size as u64,
        buf as u64,
        0,
        0,
        0,
    ) as HRESULT
}

/// Invoke a bridged COM method taking `(this, f64, f64) -> HRESULT`.
pub unsafe fn com_call_slot_f64_f64(
    obj: *mut c_void,
    slot: usize,
    a: f64,
    b: f64,
) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return E_POINTER;
    }
    let method = std::ptr::read_unaligned(vtbl.add(slot));
    if method == 0 {
        return E_NOTIMPL;
    }
    let ab = a.to_bits();
    let bb = b.to_bits();
    crate::call_guest8_xmm(
        method,
        obj as u64,
        ab,
        bb,
        0,
        0,
        0,
        0,
        0,
        [0, ab as u128, bb as u128, 0],
    )
    .0 as HRESULT
}

/// Invoke `IWICFormatConverter::Initialize` (slot 8) passing `alpha_threshold` in Win64 slot 6.
pub unsafe fn com_call_format_converter_init(
    converter: *mut c_void,
    source: *mut c_void,
    dst_format: *const Guid,
    dither: u32,
    palette: *mut c_void,
    alpha_threshold: f64,
    palette_translate: u32,
) -> HRESULT {
    if converter.is_null() {
        return E_POINTER;
    }
    let vtbl = std::ptr::read_unaligned(converter as *const *const usize);
    if vtbl.is_null() {
        return E_POINTER;
    }
    let method = std::ptr::read_unaligned(vtbl.add(8));
    if method == 0 {
        return E_NOTIMPL;
    }
    crate::call_guest8_xmm(
        method,
        converter as u64,
        source as u64,
        dst_format as u64,
        dither as u64,
        palette as u64,
        alpha_threshold.to_bits(),
        palette_translate as u64,
        0,
        [0, 0, 0, 0],
    )
    .0 as HRESULT
}
