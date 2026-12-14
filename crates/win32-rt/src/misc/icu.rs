// Ported from Wine 11.23 dlls/icu/ and include/icu.h (LGPL-2.1-or-later)
// Text API expansion follows Wine 12.0-rc2 dlls/icu/icu.spec (Wine project
// authors, LGPL-2.1-or-later) and include/icu.h (Copyright © 2016-2025
// Unicode, Inc., Unicode-3.0). See icu/NOTICE.txt for ICU permissions.
//! `icu.dll`: Windows 10+ ICU C API (`u_*`, `uloc_*`, `ucnv_*`, `ucol_*`,
//! `unorm2_*`, `ubrk_*`, `udat_*`, `unum_*`, `ucal_*`, `uidna_*`, `ubidi_*`,
//! `uenum_*`, `uscript_*`, `uset_*`, `ucpmap_*`, `uiter_*`, `utf8_*`).
//!
//! Rust implements the core text codecs, iterator providers, bidirectional
//! index maps and Unicode set algebra. Unicode tables, normalization and set
//! pattern parsing use typed adapters to Apple's existing `libicucore` loader.
//! Their results follow the installed Unicode data version. Guest text may be
//! unaligned. Break iterators pin owned UTF-16 buffers for their lifetime.
//! Exports taking or returning `f64` use `crate::win64_bridge!` + `EXTRA_EXPORTS`.

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CString};
use std::sync::{Mutex, OnceLock};

use crate::strings::read_wide_units_z;

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// ICU constants & error codes
// ---------------------------------------------------------------------------

pub const U_USING_FALLBACK_WARNING: i32 = -128;
pub const U_USING_DEFAULT_WARNING: i32 = -127;
pub const U_SAFECLONE_ALLOCATED_WARNING: i32 = -126;
pub const U_STRING_NOT_TERMINATED_WARNING: i32 = -124;

pub const U_ZERO_ERROR: i32 = 0;
pub const U_ILLEGAL_ARGUMENT_ERROR: i32 = 1;
pub const U_MISSING_RESOURCE_ERROR: i32 = 2;
pub const U_INVALID_FORMAT_ERROR: i32 = 3;
pub const U_FILE_ACCESS_ERROR: i32 = 4;
pub const U_INTERNAL_PROGRAM_ERROR: i32 = 5;
pub const U_MEMORY_ALLOCATION_ERROR: i32 = 7;
pub const U_INDEX_OUTOFBOUNDS_ERROR: i32 = 8;
pub const U_PARSE_ERROR: i32 = 9;
pub const U_INVALID_CHAR_FOUND: i32 = 10;
pub const U_TRUNCATED_CHAR_FOUND: i32 = 11;
pub const U_ILLEGAL_CHAR_FOUND: i32 = 12;
pub const U_BUFFER_OVERFLOW_ERROR: i32 = 15;
pub const U_UNSUPPORTED_ERROR: i32 = 16;
pub const U_INVALID_STATE_ERROR: i32 = 27;
pub const U_NO_WRITE_PERMISSION: i32 = 30;

pub const UBRK_DONE: i32 = -1;
pub const U_NO_NUMERIC_VALUE: f64 = -123456789.0;

#[inline]
fn u_failure(err: i32) -> bool {
    err > U_ZERO_ERROR
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct UFieldPosition {
    pub field: i32,
    pub begin_index: i32,
    pub end_index: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct UParseError {
    pub line: i32,
    pub offset: i32,
    pub pre_context: [u16; 16],
    pub post_context: [u16; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct UIDNAInfo {
    pub size: i16,
    pub is_transitional_different: i8,
    pub reserved_b3: i8,
    pub errors: u32,
    pub reserved_i2: i32,
    pub reserved_i3: i32,
}

// ---------------------------------------------------------------------------
// Dynamic Apple `/usr/lib/libicucore.A.dylib` loader (macOS + iOS)
// ---------------------------------------------------------------------------

struct IcuLib {
    handle: *mut c_void,
}

// SAFETY: dlopen handle is process-global and dlsym is thread-safe on Darwin.
unsafe impl Send for IcuLib {}
unsafe impl Sync for IcuLib {}

impl IcuLib {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn open() -> Option<Self> {
        const CANDIDATES: &[&[u8]] = &[
            b"/usr/lib/libicucore.A.dylib\0",
            b"libicucore.A.dylib\0",
            b"libicucore.dylib\0",
        ];
        unsafe {
            for p in CANDIDATES {
                let h = libc::dlopen(
                    p.as_ptr().cast::<c_char>(),
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                );
                if !h.is_null() {
                    return Some(Self { handle: h });
                }
            }
        }
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    fn open() -> Option<Self> {
        None
    }

    unsafe fn sym<T: Copy>(&self, name_z: &[u8]) -> Option<T> {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let p = libc::dlsym(self.handle, name_z.as_ptr().cast::<c_char>());
            if p.is_null() {
                None
            } else {
                Some(std::mem::transmute_copy::<*mut c_void, T>(&p))
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            let _ = (self.handle, name_z);
            None
        }
    }
}

fn icu_lib() -> Option<&'static IcuLib> {
    static LIB: OnceLock<Option<IcuLib>> = OnceLock::new();
    LIB.get_or_init(|| {
        let library = IcuLib::open();
        if library.is_none() {
            log::warn!("icu.dll could not open Apple's libicucore");
        }
        library
    })
    .as_ref()
}

macro_rules! icu_sym {
    ($name:literal, $ty:ty) => {{
        static CELL: OnceLock<Option<$ty>> = OnceLock::new();
        #[allow(unused_unsafe)] // Expansion may occur in an enclosing unsafe block.
        *CELL.get_or_init(|| {
            // Some ICU calls have no status channel. Report a missing
            // host entry once per typed lookup, before any guest output
            // or ownership transfer. Other calls also propagate status
            // or use their documented fallback.
            icu_lib().and_then(|library| {
                let entry = unsafe { library.sym::<$ty>(concat!($name, "\0").as_bytes()) };
                if entry.is_none() {
                    log::warn!("host libicucore has no {} entry point", $name);
                }
                entry
            })
        })
    }};
}

mod handles;
use handles::*;

mod icu152;
pub use icu152::*;
// @exports CloseDefaultICUGroupingLetters GetDefaultICUGroupingLetters GetICUGroupingLetter
// @exports SortCloseHandle SortGetHandle SortGetSearchKey

// The misc DLL scanner reads the parent source file only.
// ICU leaf exports
mod bidi;
pub use bidi::*;
// @exports ubidi_close ubidi_countParagraphs ubidi_countRuns ubidi_getBaseDirection
// @exports ubidi_getClassCallback ubidi_getCustomizedClass ubidi_getDirection ubidi_getLength
// @exports ubidi_getLevelAt ubidi_getLevels ubidi_getLogicalIndex ubidi_getLogicalMap
// @exports ubidi_getLogicalRun ubidi_getParaLevel ubidi_getParagraph ubidi_getParagraphByIndex
// @exports ubidi_getProcessedLength ubidi_getReorderingMode ubidi_getReorderingOptions
// @exports ubidi_getResultLength ubidi_getText ubidi_getVisualIndex ubidi_getVisualMap
// @exports ubidi_getVisualRun ubidi_isInverse ubidi_isOrderParagraphsLTR ubidi_open ubidi_openSized
// @exports ubidi_orderParagraphsLTR ubidi_setClassCallback ubidi_setContext ubidi_setInverse
// @exports ubidi_setLine ubidi_setPara ubidi_setReorderingMode ubidi_setReorderingOptions
// @exports ubidi_writeReordered ubiditransform_close ubiditransform_open ubiditransform_transform

mod catalog;
pub use catalog::*;
// @exports u_catclose u_catgets u_catopen

mod collation;
pub use collation::*;
// @exports ucol_clone ucol_cloneBinary ucol_closeElements ucol_countAvailable ucol_getAvailable
// @exports ucol_getBound ucol_getContractionsAndExpansions ucol_getDisplayName
// @exports ucol_getEquivalentReorderCodes ucol_getFunctionalEquivalent ucol_getKeywordValues
// @exports ucol_getKeywordValuesForLocale ucol_getKeywords ucol_getLocaleByType ucol_getMaxExpansion
// @exports ucol_getMaxVariable ucol_getOffset ucol_getReorderCodes ucol_getRules ucol_getRulesEx
// @exports ucol_getTailoredSet ucol_getUCAVersion ucol_getVariableTop ucol_getVersion ucol_keyHashCode
// @exports ucol_mergeSortkeys ucol_next ucol_nextSortKeyPart ucol_openAvailableLocales ucol_openBinary
// @exports ucol_openElements ucol_openRules ucol_previous ucol_primaryOrder ucol_reset ucol_safeClone
// @exports ucol_secondaryOrder ucol_setMaxVariable ucol_setOffset ucol_setReorderCodes ucol_setText
// @exports ucol_strcollIter ucol_tertiaryOrder usearch_close usearch_first usearch_following
// @exports usearch_getAttribute usearch_getBreakIterator usearch_getCollator usearch_getMatchedLength
// @exports usearch_getMatchedStart usearch_getMatchedText usearch_getOffset usearch_getPattern
// @exports usearch_getText usearch_last usearch_next usearch_open usearch_openFromCollator
// @exports usearch_preceding usearch_previous usearch_reset usearch_setAttribute
// @exports usearch_setBreakIterator usearch_setCollator usearch_setOffset usearch_setPattern
// @exports usearch_setText uspoof_areConfusable uspoof_areConfusableUTF8 uspoof_check uspoof_check2
// @exports uspoof_check2UTF8 uspoof_checkUTF8 uspoof_clone uspoof_close uspoof_closeCheckResult
// @exports uspoof_getAllowedChars uspoof_getAllowedLocales uspoof_getCheckResultChecks
// @exports uspoof_getCheckResultNumerics uspoof_getCheckResultRestrictionLevel uspoof_getChecks
// @exports uspoof_getInclusionSet uspoof_getRecommendedSet uspoof_getRestrictionLevel
// @exports uspoof_getSkeleton uspoof_getSkeletonUTF8 uspoof_open uspoof_openCheckResult
// @exports uspoof_openFromSerialized uspoof_openFromSource uspoof_serialize uspoof_setAllowedChars
// @exports uspoof_setAllowedLocales uspoof_setChecks uspoof_setRestrictionLevel usprep_close
// @exports usprep_open usprep_openByType usprep_prepare

mod conversion;
pub use conversion::*;
// @exports UCNV_FROM_U_CALLBACK_ESCAPE UCNV_FROM_U_CALLBACK_SKIP UCNV_FROM_U_CALLBACK_STOP
// @exports UCNV_FROM_U_CALLBACK_SUBSTITUTE UCNV_TO_U_CALLBACK_ESCAPE UCNV_TO_U_CALLBACK_SKIP
// @exports UCNV_TO_U_CALLBACK_STOP UCNV_TO_U_CALLBACK_SUBSTITUTE ucasemap_close
// @exports ucasemap_getBreakIterator ucasemap_getLocale ucasemap_getOptions ucasemap_open
// @exports ucasemap_setBreakIterator ucasemap_setLocale ucasemap_setOptions ucasemap_toTitle
// @exports ucasemap_utf8FoldCase ucasemap_utf8ToLower ucasemap_utf8ToTitle ucasemap_utf8ToUpper
// @exports ucnv_cbFromUWriteBytes ucnv_cbFromUWriteSub ucnv_cbFromUWriteUChars ucnv_cbToUWriteSub
// @exports ucnv_cbToUWriteUChars ucnv_clone ucnv_convertEx ucnv_countAliases ucnv_countStandards
// @exports ucnv_detectUnicodeSignature ucnv_fixFileSeparator ucnv_flushCache ucnv_fromAlgorithmic
// @exports ucnv_fromUCountPending ucnv_fromUnicode ucnv_getAlias ucnv_getAliases ucnv_getCCSID
// @exports ucnv_getCanonicalName ucnv_getDisplayName ucnv_getFromUCallBack ucnv_getInvalidChars
// @exports ucnv_getInvalidUChars ucnv_getNextUChar ucnv_getPlatform ucnv_getStandard
// @exports ucnv_getStandardName ucnv_getStarters ucnv_getSubstChars ucnv_getToUCallBack
// @exports ucnv_getUnicodeSet ucnv_isAmbiguous ucnv_isFixedWidth ucnv_openAllNames ucnv_openCCSID
// @exports ucnv_openPackage ucnv_openStandardNames ucnv_safeClone ucnv_setDefaultName ucnv_setFallback
// @exports ucnv_setFromUCallBack ucnv_setSubstChars ucnv_setSubstString ucnv_setToUCallBack
// @exports ucnv_toAlgorithmic ucnv_toUCountPending ucnv_toUnicode ucnv_usesFallback ucnvsel_close
// @exports ucnvsel_open ucnvsel_openFromSerialized ucnvsel_selectForString ucnvsel_selectForUTF8
// @exports ucnvsel_serialize ucsdet_close ucsdet_detect ucsdet_detectAll ucsdet_enableInputFilter
// @exports ucsdet_getAllDetectableCharsets ucsdet_getConfidence ucsdet_getLanguage ucsdet_getName
// @exports ucsdet_getUChars ucsdet_isInputFilterEnabled ucsdet_open ucsdet_setDeclaredEncoding
// @exports ucsdet_setText utrans_clone utrans_close utrans_countAvailableIDs utrans_getSourceSet
// @exports utrans_getUnicodeID utrans_openIDs utrans_openInverse utrans_openU utrans_register
// @exports utrans_setFilter utrans_toRules utrans_trans utrans_transIncremental
// @exports utrans_transIncrementalUChars utrans_transUChars utrans_unregisterID

mod dates;
pub use dates::*;
// @exports ucal_countAvailable ucal_equivalentTo ucal_getAvailable ucal_getCanonicalTimeZoneID
// @exports ucal_getDSTSavings ucal_getDayOfWeekType ucal_getHostTimeZone
// @exports ucal_getKeywordValuesForLocale ucal_getLimit ucal_getLocaleByType
// @exports ucal_getTimeZoneDisplayName ucal_getTimeZoneID ucal_getTimeZoneIDForWindowsID
// @exports ucal_getTimeZoneOffsetFromLocal ucal_getTimeZoneTransitionDate ucal_getType
// @exports ucal_getWeekendTransition ucal_getWindowsTimeZoneID ucal_openCountryTimeZones
// @exports ucal_openTimeZoneIDEnumeration ucal_openTimeZones ucal_setDefaultTimeZone ucal_setTimeZone
// @exports udat_adoptNumberFormat udat_adoptNumberFormatForFields udat_countAvailable
// @exports udat_formatCalendar udat_formatCalendarForFields udat_getAvailable udat_getBooleanAttribute
// @exports udat_getContext udat_getLocaleByType udat_getNumberFormatForField udat_isLenient
// @exports udat_parseCalendar udat_setBooleanAttribute udat_setContext udat_setLenient udat_setSymbols
// @exports udat_toCalendarDateField udatpg_addPattern udatpg_clone udatpg_close
// @exports udatpg_getAppendItemFormat udatpg_getAppendItemName udatpg_getBaseSkeleton
// @exports udatpg_getBestPattern udatpg_getBestPatternWithOptions udatpg_getDateTimeFormat
// @exports udatpg_getDecimal udatpg_getDefaultHourCycle udatpg_getFieldDisplayName
// @exports udatpg_getPatternForSkeleton udatpg_getSkeleton udatpg_open udatpg_openBaseSkeletons
// @exports udatpg_openEmpty udatpg_openSkeletons udatpg_replaceFieldTypes
// @exports udatpg_replaceFieldTypesWithOptions udatpg_setAppendItemFormat udatpg_setAppendItemName
// @exports udatpg_setDateTimeFormat udatpg_setDecimal udtitvfmt_close udtitvfmt_closeResult
// @exports udtitvfmt_getContext udtitvfmt_open udtitvfmt_openResult udtitvfmt_resultAsValue
// @exports udtitvfmt_setContext ureldatefmt_close ureldatefmt_closeResult
// @exports ureldatefmt_combineDateAndTime ureldatefmt_open ureldatefmt_openResult
// @exports ureldatefmt_resultAsValue utmscale_fromInt64 utmscale_getTimeScaleValue utmscale_toInt64
use dates::{
    udat_formatForFields, udtitvfmt_format, udtitvfmt_formatToResult, ureldatefmt_format,
    ureldatefmt_formatNumeric, ureldatefmt_formatNumericToResult, ureldatefmt_formatToResult,
};

mod locale;
pub use locale::*;
// @exports uenum_openCharStringsEnumeration uenum_openUCharStringsEnumeration ugender_getInstance
// @exports ugender_getListGender uldn_close uldn_getContext uldn_getDialectHandling uldn_getLocale
// @exports uldn_keyDisplayName uldn_keyValueDisplayName uldn_languageDisplayName
// @exports uldn_localeDisplayName uldn_open uldn_openForContext uldn_regionDisplayName
// @exports uldn_scriptCodeDisplayName uldn_scriptDisplayName uldn_variantDisplayName
// @exports uloc_acceptLanguage uloc_acceptLanguageFromHTTP uloc_addLikelySubtags
// @exports uloc_getCharacterOrientation uloc_getDisplayCountry uloc_getDisplayKeyword
// @exports uloc_getDisplayKeywordValue uloc_getDisplayLanguage uloc_getDisplayName
// @exports uloc_getDisplayScript uloc_getDisplayVariant uloc_getISOCountries uloc_getISOLanguages
// @exports uloc_getKeywordValue uloc_getLineOrientation uloc_minimizeSubtags uloc_openAvailableByType
// @exports uloc_openKeywords uloc_setKeywordValue uloc_toLegacyKey uloc_toLegacyType
// @exports uloc_toUnicodeLocaleKey uloc_toUnicodeLocaleType ulocdata_close ulocdata_getCLDRVersion
// @exports ulocdata_getDelimiter ulocdata_getExemplarSet ulocdata_getLocaleDisplayPattern
// @exports ulocdata_getLocaleSeparator ulocdata_getMeasurementSystem ulocdata_getNoSubstitute
// @exports ulocdata_getPaperSize ulocdata_open ulocdata_setNoSubstitute uregion_areEqual
// @exports uregion_contains uregion_getAvailable uregion_getContainedRegions
// @exports uregion_getContainedRegionsOfType uregion_getContainingRegion
// @exports uregion_getContainingRegionOfType uregion_getNumericCode uregion_getPreferredValues
// @exports uregion_getRegionCode uregion_getRegionFromCode uregion_getRegionFromNumericCode
// @exports uregion_getType ures_close ures_getBinary ures_getByIndex ures_getByKey ures_getInt
// @exports ures_getIntVector ures_getKey ures_getLocaleByType ures_getNextResource ures_getNextString
// @exports ures_getSize ures_getString ures_getStringByIndex ures_getStringByKey ures_getType
// @exports ures_getUInt ures_getUTF8String ures_getUTF8StringByIndex ures_getUTF8StringByKey
// @exports ures_getVersion ures_hasNext ures_open ures_openAvailableLocales ures_openDirect ures_openU
// @exports ures_resetIterator

mod messages;
pub use messages::*;
// @exports u_formatMessage u_formatMessageWithError u_parseMessage u_parseMessageWithError
// @exports u_vformatMessage u_vformatMessageWithError u_vparseMessage u_vparseMessageWithError
// @exports umsg_format umsg_parse umsg_vformat umsg_vparse

mod numbers;
pub use numbers::*;
// @exports ucfpos_close ucfpos_constrainCategory ucfpos_constrainField ucfpos_getCategory
// @exports ucfpos_getField ucfpos_getIndexes ucfpos_getInt64IterationContext ucfpos_matchesField
// @exports ucfpos_open ucfpos_reset ucfpos_setInt64IterationContext ucfpos_setState ucurr_forLocale
// @exports ucurr_getDefaultFractionDigits ucurr_getDefaultFractionDigitsForUsage
// @exports ucurr_getKeywordValuesForLocale ucurr_getName ucurr_getNumericCode ucurr_getPluralName
// @exports ucurr_openISOCurrencies ucurr_register ucurr_unregister ufieldpositer_close
// @exports ufieldpositer_next ufieldpositer_open ufmt_close ufmt_getArrayItemByIndex
// @exports ufmt_getArrayLength ufmt_getDecNumChars ufmt_getInt64 ufmt_getLong ufmt_getObject
// @exports ufmt_getType ufmt_getUChars ufmt_isNumeric ufmt_open ufmtval_getString ufmtval_nextPosition
// @exports ulistfmt_close ulistfmt_closeResult ulistfmt_format ulistfmt_formatStringsToResult
// @exports ulistfmt_open ulistfmt_openForType ulistfmt_openResult ulistfmt_resultAsValue
// @exports umsg_applyPattern umsg_autoQuoteApostrophe umsg_clone umsg_close umsg_getLocale umsg_open
// @exports umsg_setLocale umsg_toPattern unum_applyPattern unum_countAvailable unum_formatDecimal
// @exports unum_formatUFormattable unum_getAvailable unum_getContext unum_getLocaleByType
// @exports unum_getTextAttribute unum_parseDecimal unum_parseToUFormattable unum_setContext
// @exports unum_setTextAttribute unumf_close unumf_closeResult unumf_formatDecimal unumf_formatInt
// @exports unumf_openForSkeletonAndLocale unumf_openForSkeletonAndLocaleWithError unumf_openResult
// @exports unumf_resultAsValue unumf_resultGetAllFieldPositions unumf_resultNextFieldPosition
// @exports unumf_resultToDecimalNumber unumf_resultToString unumrf_close unumrf_closeResult
// @exports unumrf_formatDecimalRange unumrf_openForSkeletonWithCollapseAndIdentityFallback
// @exports unumrf_openResult unumrf_resultAsValue unumrf_resultGetFirstDecimalNumber
// @exports unumrf_resultGetIdentityResult unumrf_resultGetSecondDecimalNumber unumsys_close
// @exports unumsys_getDescription unumsys_getName unumsys_getRadix unumsys_isAlgorithmic unumsys_open
// @exports unumsys_openAvailableNames unumsys_openByName uplrules_close uplrules_getKeywords
// @exports uplrules_open uplrules_openForType uplrules_selectFormatted
use numbers::{
    ucurr_countCurrencies, ucurr_forLocaleAndDate, ucurr_getRoundingIncrement,
    ucurr_getRoundingIncrementForUsage, ucurr_isAvailable, ufmt_getDate, ufmt_getDouble,
    unum_formatDoubleForFields, unumf_formatDouble, unumrf_formatDoubleRange, uplrules_select,
};

mod regex;
pub use regex::*;
// @exports ubrk_clone ubrk_getBinaryRules ubrk_getLocaleByType ubrk_getRuleStatusVec
// @exports ubrk_openBinaryRules ubrk_openRules ubrk_refreshUText ubrk_safeClone ubrk_setUText
// @exports uregex_appendReplacement uregex_appendReplacementUText uregex_appendTail
// @exports uregex_appendTailUText uregex_clone uregex_close uregex_end uregex_end64 uregex_find
// @exports uregex_find64 uregex_findNext uregex_flags uregex_getFindProgressCallback
// @exports uregex_getMatchCallback uregex_getStackLimit uregex_getText uregex_getTimeLimit
// @exports uregex_getUText uregex_group uregex_groupCount uregex_groupNumberFromCName
// @exports uregex_groupNumberFromName uregex_groupUText uregex_hasAnchoringBounds
// @exports uregex_hasTransparentBounds uregex_hitEnd uregex_lookingAt uregex_lookingAt64
// @exports uregex_matches uregex_matches64 uregex_open uregex_openC uregex_openUText uregex_pattern
// @exports uregex_patternUText uregex_refreshUText uregex_regionEnd uregex_regionEnd64
// @exports uregex_regionStart uregex_regionStart64 uregex_replaceAll uregex_replaceAllUText
// @exports uregex_replaceFirst uregex_replaceFirstUText uregex_requireEnd uregex_reset uregex_reset64
// @exports uregex_setFindProgressCallback uregex_setMatchCallback uregex_setRegion uregex_setRegion64
// @exports uregex_setRegionAndStart uregex_setStackLimit uregex_setText uregex_setTimeLimit
// @exports uregex_setUText uregex_split uregex_splitUText uregex_start uregex_start64
// @exports uregex_useAnchoringBounds uregex_useTransparentBounds utext_char32At utext_clone
// @exports utext_close utext_copy utext_current32 utext_equals utext_extract utext_freeze
// @exports utext_getNativeIndex utext_getPreviousNativeIndex utext_hasMetaData utext_isLengthExpensive
// @exports utext_isWritable utext_moveIndex32 utext_nativeLength utext_next32 utext_next32From
// @exports utext_openUChars utext_openUTF8 utext_previous32 utext_previous32From utext_replace
// @exports utext_setNativeIndex utext_setup

mod scripts;
pub use scripts::*;
// @exports unorm2_close unorm2_getInstance unorm2_openFiltered uscript_breaksBetweenLetters
// @exports uscript_getCode uscript_getSampleString uscript_getScriptExtensions uscript_getUsage
// @exports uscript_hasScript uscript_isCased

mod tracing;
pub use tracing::*;
// @exports utrace_format utrace_functionName utrace_getFunctions utrace_getLevel utrace_setFunctions
// @exports utrace_setLevel utrace_vformat

mod trie;
pub use trie::*;
// @exports ucptrie_close ucptrie_get ucptrie_getRange ucptrie_getType ucptrie_getValueWidth
// @exports ucptrie_internalSmallIndex ucptrie_internalSmallU8Index ucptrie_internalU8PrevIndex
// @exports ucptrie_openFromBinary ucptrie_toBinary umutablecptrie_buildImmutable umutablecptrie_clone
// @exports umutablecptrie_close umutablecptrie_fromUCPMap umutablecptrie_fromUCPTrie
// @exports umutablecptrie_get umutablecptrie_getRange umutablecptrie_open umutablecptrie_set
// @exports umutablecptrie_setRange

// ---------------------------------------------------------------------------
// Unaligned guest marshaling helpers
// ---------------------------------------------------------------------------

#[inline]
unsafe fn read_err(p: *mut i32) -> i32 {
    if text_span(p, 1, true) {
        p.read_unaligned()
    } else {
        U_ILLEGAL_ARGUMENT_ERROR
    }
}

#[inline]
unsafe fn write_err(p: *mut i32, code: i32) {
    // A guest callback may have changed the mapping during dispatch.
    if text_span(p, 1, true) {
        p.write_unaligned(code);
    }
}

unsafe fn read_u16_aligned(src: *const u16, len: i32) -> Vec<u16> {
    if src.is_null() || len == 0 {
        return Vec::new();
    }
    const MAX_U16: usize = 32 * 1024 * 1024;
    if len < 0 {
        read_wide_units_z(src, MAX_U16)
    } else {
        let n = (len as usize).min(MAX_U16);
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(std::ptr::read_unaligned(src.add(i)));
        }
        out
    }
}

unsafe fn write_u16_icu(
    dst: *mut u16,
    cap: i32,
    units: &[u16],
    err: &mut i32,
) -> i32 {
    let needed = units.len() as i32;
    if cap < 0 || (cap > 0 && dst.is_null()) {
        *err = U_ILLEGAL_ARGUMENT_ERROR;
        return 0;
    }
    if needed > cap {
        if cap > 0 && !dst.is_null() {
            for (i, &u) in units[..cap as usize].iter().enumerate() {
                std::ptr::write_unaligned(dst.add(i), u);
            }
        }
        *err = U_BUFFER_OVERFLOW_ERROR;
        return needed;
    }
    if !dst.is_null() {
        for (i, &u) in units.iter().enumerate() {
            std::ptr::write_unaligned(dst.add(i), u);
        }
        if needed < cap {
            std::ptr::write_unaligned(dst.add(units.len()), 0u16);
            if *err == U_STRING_NOT_TERMINATED_WARNING {
                *err = U_ZERO_ERROR;
            }
        } else {
            *err = U_STRING_NOT_TERMINATED_WARNING;
        }
    } else if needed == 0 && cap == 0 {
        *err = U_STRING_NOT_TERMINATED_WARNING;
    }
    needed
}

unsafe fn write_cstr_icu(
    dst: *mut c_char,
    cap: i32,
    bytes: &[u8],
    err: &mut i32,
) -> i32 {
    let needed = bytes.len() as i32;
    if cap < 0 || (cap > 0 && dst.is_null()) {
        *err = U_ILLEGAL_ARGUMENT_ERROR;
        return 0;
    }
    if needed > cap {
        if cap > 0 && !dst.is_null() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, cap as usize);
        }
        *err = U_BUFFER_OVERFLOW_ERROR;
        return needed;
    }
    if !dst.is_null() {
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, bytes.len());
        }
        if needed < cap {
            std::ptr::write_unaligned((dst as *mut u8).add(bytes.len()), 0u8);
            if *err == U_STRING_NOT_TERMINATED_WARNING {
                *err = U_ZERO_ERROR;
            }
        } else {
            *err = U_STRING_NOT_TERMINATED_WARNING;
        }
    } else if needed == 0 && cap == 0 {
        *err = U_STRING_NOT_TERMINATED_WARNING;
    }
    needed
}

unsafe fn copy_host_u16_to_guest(dst: *mut u16, cap: i32, host: &[u16], written: i32) {
    if dst.is_null() || cap <= 0 {
        return;
    }
    let cap_u = cap as usize;
    let count = (written.max(0) as usize).min(cap_u).min(host.len());
    for i in 0..count {
        std::ptr::write_unaligned(dst.add(i), host[i]);
    }
    if count < cap_u && count < host.len() {
        std::ptr::write_unaligned(dst.add(count), host[count]);
    }
}

// ---------------------------------------------------------------------------
// Owned text pins for UBreakIterator and fallback objects
// ---------------------------------------------------------------------------

struct FallbackBreakIter {
    text: Vec<u16>,
    boundaries: Vec<i32>,
    pos_idx: usize,
}

impl FallbackBreakIter {
    fn new(kind: i32, text: Vec<u16>) -> Self {
        let boundaries = compute_fallback_boundaries(kind, &text);
        Self {
            text,
            boundaries,
            pos_idx: 0,
        }
    }

    fn set_text(&mut self, kind: i32, text: Vec<u16>) {
        self.boundaries = compute_fallback_boundaries(kind, &text);
        self.text = text;
        self.pos_idx = 0;
    }
}

fn compute_fallback_boundaries(kind: i32, text: &[u16]) -> Vec<i32> {
    let mut b = vec![0i32];
    if text.is_empty() {
        return b;
    }
    let s = String::from_utf16_lossy(text);
    let mut offset = 0i32;
    let mut prev_is_alnum = false;
    let mut prev_is_space = false;
    for (idx, ch) in s.chars().enumerate() {
        let u16_len = ch.len_utf16() as i32;
        if idx > 0 {
            let cur_alnum = ch.is_alphanumeric() || ch == '_';
            let cur_space = ch.is_whitespace();
            let is_brk = match kind {
                0 => true,                                            // UBRK_CHARACTER
                1 => cur_alnum != prev_is_alnum || cur_space != prev_is_space, // UBRK_WORD
                2 => prev_is_space && !cur_space,                     // UBRK_LINE
                _ => false,                                           // UBRK_SENTENCE / TITLE
            };
            if is_brk {
                b.push(offset);
            }
        }
        offset += u16_len;
        if kind == 3 && matches!(ch, '.' | '!' | '?') {
            b.push(offset);
        }
        prev_is_alnum = ch.is_alphanumeric() || ch == '_';
        prev_is_space = ch.is_whitespace();
    }
    if *b.last().unwrap_or(&0) != text.len() as i32 {
        b.push(text.len() as i32);
    }
    b
}

enum BreakHandle {
    Native {
        ptr: *mut c_void,
        // Native clones retain references to the same provider and binary rules.
        _pinned_text: std::sync::Arc<Vec<u16>>,
        _pinned_binary: Option<std::sync::Arc<Vec<u64>>>,
        _pinned_utext: Option<regex::TextPin>,
        adopted: bool,
    },
    Fallback {
        kind: i32,
        inner: FallbackBreakIter,
    },
}

// SAFETY: native UBreakIterator handle is owned exclusively inside Mutex table or guarded by handle lock.
unsafe impl Send for BreakHandle {}

fn ubrk_registry() -> &'static Mutex<HashMap<usize, BreakHandle>> {
    static MAP: OnceLock<Mutex<HashMap<usize, BreakHandle>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

static FALLBACK_HANDLE_SEQ: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0x1C00_0001);

fn next_fallback_handle() -> *mut c_void {
    FALLBACK_HANDLE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as *mut c_void
}

// ---------------------------------------------------------------------------
// Float-bridged exports (Win64 XMM ABI exact on aarch64)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn u_get_numeric_value_impl(c: i32) -> f64 {
    if let Some(f) = icu_sym!("u_getNumericValue", unsafe extern "C" fn(i32) -> f64) {
        return f(c);
    }
    match char::from_u32(c as u32).and_then(|ch| ch.to_digit(10)) {
        Some(d) => d as f64,
        None => U_NO_NUMERIC_VALUE,
    }
}
crate::win64_bridge!(fn u_get_numeric_value_impl(i32) -> f64);

#[allow(unused_mut, unused_variables)]
mod ucal_now_wrap {
    use super::*;
    pub(super) unsafe extern "win64" fn ucal_get_now_impl() -> f64 {
        if let Some(f) = icu_sym!("ucal_getNow", unsafe extern "C" fn() -> f64) {
            return f();
        }
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    }
    crate::win64_bridge!(fn ucal_get_now_impl() -> f64);
}
use ucal_now_wrap::ucal_get_now_impl;

unsafe extern "win64" fn ucal_get_millis_impl(cal: *const c_void, status: *mut i32) -> f64 {
    with_status(status, 0.0, |err| {
        require(valid_calendar(cal))?;
        let f = icu_sym!(
            "ucal_getMillis",
            unsafe extern "C" fn(*const c_void, *mut i32) -> f64
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, err))
    })
}
crate::win64_bridge!(fn ucal_get_millis_impl(*const c_void, *mut i32) -> f64);

unsafe extern "win64" fn ucal_set_millis_impl(cal: *mut c_void, date: f64, status: *mut i32) {
    with_status(status, (), |err| {
        require(owned_calendar(cal))?;
        let f = icu_sym!(
            "ucal_setMillis",
            unsafe extern "C" fn(*mut c_void, f64, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, date, err))
    })
}
crate::win64_bridge!(fn ucal_set_millis_impl(*mut c_void, f64, *mut i32) -> ());

unsafe extern "win64" fn ucal_get_gregorian_change_impl(
    cal: *const c_void,
    status: *mut i32,
) -> f64 {
    with_status(status, 0.0, |err| {
        require(valid_calendar(cal))?;
        let f = icu_sym!(
            "ucal_getGregorianChange",
            unsafe extern "C" fn(*const c_void, *mut i32) -> f64
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, err))
    })
}
crate::win64_bridge!(fn ucal_get_gregorian_change_impl(*const c_void, *mut i32) -> f64);

unsafe extern "win64" fn ucal_set_gregorian_change_impl(
    cal: *mut c_void,
    date: f64,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        require(owned_calendar(cal))?;
        let f = icu_sym!(
            "ucal_setGregorianChange",
            unsafe extern "C" fn(*mut c_void, f64, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, date, err))
    })
}
crate::win64_bridge!(fn ucal_set_gregorian_change_impl(*mut c_void, f64, *mut i32) -> ());

unsafe extern "win64" fn ucal_is_weekend_impl(
    cal: *const c_void,
    date: f64,
    status: *mut i32,
) -> i8 {
    with_status(status, 0, |err| {
        require(valid_calendar(cal))?;
        let f = icu_sym!(
            "ucal_isWeekend",
            unsafe extern "C" fn(*const c_void, f64, *mut i32) -> i8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, date, err))
    })
}
crate::win64_bridge!(fn ucal_is_weekend_impl(*const c_void, f64, *mut i32) -> i8);

unsafe extern "win64" fn ucal_get_field_difference_impl(
    cal: *mut c_void,
    target: f64,
    field: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        require(owned_calendar(cal) && (0..dates::UCAL_FIELD_COUNT).contains(&field))?;
        let f = icu_sym!(
            "ucal_getFieldDifference",
            unsafe extern "C" fn(*mut c_void, f64, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, target, field, err))
    })
}
crate::win64_bridge!(fn ucal_get_field_difference_impl(*mut c_void, f64, i32, *mut i32) -> i32);

unsafe extern "win64" fn udat_format_impl(
    format: *const c_void,
    date: f64,
    result: *mut u16,
    result_len: i32,
    position: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_date(format))?;
        optional_output(position)?;
        let format_value = icu_sym!(
            "udat_format",
            unsafe extern "C" fn(
                *const c_void,
                f64,
                *mut u16,
                i32,
                *mut UFieldPosition,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::output(result, result_len, |out| {
            dates::field_position(position, |field| {
                format_value(format, date, out, result_len, field, err)
            })
        })
    })
}
crate::win64_bridge!(
    fn udat_format_impl(*const c_void, f64, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
);

unsafe extern "win64" fn udat_parse_impl(
    format: *const c_void,
    text: *const u16,
    text_len: i32,
    parse_pos: *mut i32,
    status: *mut i32,
) -> f64 {
    with_status(status, 0.0, |err| {
        require(valid_date(format))?;
        let parse = icu_sym!(
            "udat_parse",
            unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32, *mut i32) -> f64
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::parse_text(text, text_len, parse_pos, |units, length, position| {
            parse(format, units, length, position, err)
        })
    })
}
crate::win64_bridge!(fn udat_parse_impl(*const c_void, *const u16, i32, *mut i32, *mut i32) -> f64);

unsafe extern "win64" fn udat_get_2digit_year_start_impl(
    fmt: *const c_void,
    status: *mut i32,
) -> f64 {
    with_status(status, 0.0, |err| {
        require(valid_date(fmt))?;
        let f = icu_sym!(
            "udat_get2DigitYearStart",
            unsafe extern "C" fn(*const c_void, *mut i32) -> f64
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(fmt, err))
    })
}
crate::win64_bridge!(fn udat_get_2digit_year_start_impl(*const c_void, *mut i32) -> f64);

unsafe extern "win64" fn udat_set_2digit_year_start_impl(
    fmt: *mut c_void,
    d: f64,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        require(valid_date(fmt))?;
        let f = icu_sym!(
            "udat_set2DigitYearStart",
            unsafe extern "C" fn(*mut c_void, f64, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(fmt, d, err))
    })
}
crate::win64_bridge!(fn udat_set_2digit_year_start_impl(*mut c_void, f64, *mut i32) -> ());

unsafe extern "win64" fn unum_format_double_impl(
    fmt: *const c_void,
    number: f64,
    result: *mut u16,
    result_len: i32,
    pos: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_number(fmt))?;
        optional_output(pos)?;
        let format_value = icu_sym!(
            "unum_formatDouble",
            unsafe extern "C" fn(*const c_void, f64, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::output(result, result_len, |out| {
            dates::field_position(pos, |field| {
                format_value(fmt, number, out, result_len, field, err)
            })
        })
    })
}
crate::win64_bridge!(
    fn unum_format_double_impl(*const c_void, f64, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
);

unsafe extern "win64" fn unum_format_double_currency_impl(
    fmt: *const c_void,
    number: f64,
    currency: *mut u16,
    result: *mut u16,
    result_len: i32,
    pos: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_number(fmt))?;
        optional_output(pos)?;
        let mut iso = numbers::iso_code(currency)?;
        let format_value = icu_sym!(
            "unum_formatDoubleCurrency",
            unsafe extern "C" fn(*const c_void, f64, *mut u16, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::output(result, result_len, |out| {
            dates::field_position(pos, |field| {
                format_value(fmt, number, iso.as_mut_ptr(), out, result_len, field, err)
            })
        })
    })
}
crate::win64_bridge!(
    fn unum_format_double_currency_impl(
        *const c_void,
        f64,
        *mut u16,
        *mut u16,
        i32,
        *mut UFieldPosition,
        *mut i32
    ) -> i32
);

unsafe extern "win64" fn unum_parse_double_impl(
    fmt: *const c_void,
    text: *const u16,
    text_len: i32,
    parse_pos: *mut i32,
    status: *mut i32,
) -> f64 {
    with_status(status, 0.0, |err| {
        require(valid_number(fmt))?;
        let parse = icu_sym!(
            "unum_parseDouble",
            unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32, *mut i32) -> f64
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        numbers::parse_number(text, text_len, parse_pos, |units, length, position| {
            parse(fmt, units, length, position, err)
        })
    })
}
crate::win64_bridge!(
    fn unum_parse_double_impl(*const c_void, *const u16, i32, *mut i32, *mut i32) -> f64
);

unsafe extern "win64" fn unum_parse_double_currency_impl(
    fmt: *const c_void,
    text: *const u16,
    text_len: i32,
    parse_pos: *mut i32,
    currency: *mut u16,
    status: *mut i32,
) -> f64 {
    with_status(status, 0.0, |err| {
        require(valid_number(fmt))?;
        output(currency, 4)?;
        let parse = icu_sym!(
            "unum_parseDoubleCurrency",
            unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32, *mut u16, *mut i32) -> f64
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let mut iso = [0u16; 4];
        let result = numbers::parse_number(text, text_len, parse_pos, |units, length, position| {
            parse(fmt, units, length, position, iso.as_mut_ptr(), err)
        })?;
        let count = if u_failure(*err) { 1 } else { 4 };
        for (i, &unit) in iso[..count].iter().enumerate() {
            currency.add(i).write_unaligned(unit);
        }
        Ok(result)
    })
}
crate::win64_bridge!(
    fn unum_parse_double_currency_impl(*const c_void, *const u16, i32, *mut i32, *mut u16, *mut i32) -> f64
);

unsafe extern "win64" fn unum_get_double_attribute_impl(fmt: *const c_void, attr: i32) -> f64 {
    if !valid_number(fmt) {
        return -1.0;
    }
    let Some(f) = icu_sym!(
        "unum_getDoubleAttribute",
        unsafe extern "C" fn(*const c_void, i32) -> f64
    ) else {
        return -1.0;
    };
    f(fmt, attr)
}
crate::win64_bridge!(fn unum_get_double_attribute_impl(*const c_void, i32) -> f64);

unsafe extern "win64" fn unum_set_double_attribute_impl(
    fmt: *mut c_void,
    attr: i32,
    new_val: f64,
) {
    if !owned_number(fmt) {
        return;
    }
    if let Some(f) = icu_sym!(
        "unum_setDoubleAttribute",
        unsafe extern "C" fn(*mut c_void, i32, f64)
    ) {
        f(fmt, attr, new_val);
    }
}
crate::win64_bridge!(fn unum_set_double_attribute_impl(*mut c_void, i32, f64) -> ());

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    // ICU leaf bridges
    crate::Export {
        name: "udat_formatForFields",
        ptr: crate::Ptr(crate::bridge_entry!(udat_formatForFields)),
    },
    crate::Export {
        name: "udtitvfmt_format",
        ptr: crate::Ptr(crate::bridge_entry!(udtitvfmt_format)),
    },
    crate::Export {
        name: "udtitvfmt_formatToResult",
        ptr: crate::Ptr(crate::bridge_entry!(udtitvfmt_formatToResult)),
    },
    crate::Export {
        name: "ureldatefmt_format",
        ptr: crate::Ptr(crate::bridge_entry!(ureldatefmt_format)),
    },
    crate::Export {
        name: "ureldatefmt_formatNumeric",
        ptr: crate::Ptr(crate::bridge_entry!(ureldatefmt_formatNumeric)),
    },
    crate::Export {
        name: "ureldatefmt_formatNumericToResult",
        ptr: crate::Ptr(crate::bridge_entry!(ureldatefmt_formatNumericToResult)),
    },
    crate::Export {
        name: "ureldatefmt_formatToResult",
        ptr: crate::Ptr(crate::bridge_entry!(ureldatefmt_formatToResult)),
    },
    crate::Export {
        name: "ucurr_countCurrencies",
        ptr: crate::Ptr(crate::bridge_entry!(ucurr_countCurrencies)),
    },
    crate::Export {
        name: "ucurr_forLocaleAndDate",
        ptr: crate::Ptr(crate::bridge_entry!(ucurr_forLocaleAndDate)),
    },
    crate::Export {
        name: "ucurr_getRoundingIncrement",
        ptr: crate::Ptr(crate::bridge_entry!(ucurr_getRoundingIncrement)),
    },
    crate::Export {
        name: "ucurr_getRoundingIncrementForUsage",
        ptr: crate::Ptr(crate::bridge_entry!(ucurr_getRoundingIncrementForUsage)),
    },
    crate::Export {
        name: "ucurr_isAvailable",
        ptr: crate::Ptr(crate::bridge_entry!(ucurr_isAvailable)),
    },
    crate::Export {
        name: "ufmt_getDate",
        ptr: crate::Ptr(crate::bridge_entry!(ufmt_getDate)),
    },
    crate::Export {
        name: "ufmt_getDouble",
        ptr: crate::Ptr(crate::bridge_entry!(ufmt_getDouble)),
    },
    crate::Export {
        name: "unum_formatDoubleForFields",
        ptr: crate::Ptr(crate::bridge_entry!(unum_formatDoubleForFields)),
    },
    crate::Export {
        name: "unumf_formatDouble",
        ptr: crate::Ptr(crate::bridge_entry!(unumf_formatDouble)),
    },
    crate::Export {
        name: "unumrf_formatDoubleRange",
        ptr: crate::Ptr(crate::bridge_entry!(unumrf_formatDoubleRange)),
    },
    crate::Export {
        name: "uplrules_select",
        ptr: crate::Ptr(crate::bridge_entry!(uplrules_select)),
    },
    crate::Export {
        name: "u_getNumericValue",
        ptr: crate::Ptr(crate::bridge_entry!(u_get_numeric_value_impl)),
    },
    crate::Export {
        name: "ucal_getNow",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_get_now_impl)),
    },
    crate::Export {
        name: "ucal_getMillis",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_get_millis_impl)),
    },
    crate::Export {
        name: "ucal_setMillis",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_set_millis_impl)),
    },
    crate::Export {
        name: "ucal_getGregorianChange",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_get_gregorian_change_impl)),
    },
    crate::Export {
        name: "ucal_setGregorianChange",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_set_gregorian_change_impl)),
    },
    crate::Export {
        name: "ucal_isWeekend",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_is_weekend_impl)),
    },
    crate::Export {
        name: "ucal_getFieldDifference",
        ptr: crate::Ptr(crate::bridge_entry!(ucal_get_field_difference_impl)),
    },
    crate::Export {
        name: "udat_format",
        ptr: crate::Ptr(crate::bridge_entry!(udat_format_impl)),
    },
    crate::Export {
        name: "udat_parse",
        ptr: crate::Ptr(crate::bridge_entry!(udat_parse_impl)),
    },
    crate::Export {
        name: "udat_get2DigitYearStart",
        ptr: crate::Ptr(crate::bridge_entry!(udat_get_2digit_year_start_impl)),
    },
    crate::Export {
        name: "udat_set2DigitYearStart",
        ptr: crate::Ptr(crate::bridge_entry!(udat_set_2digit_year_start_impl)),
    },
    crate::Export {
        name: "unum_formatDouble",
        ptr: crate::Ptr(crate::bridge_entry!(unum_format_double_impl)),
    },
    crate::Export {
        name: "unum_formatDoubleCurrency",
        ptr: crate::Ptr(crate::bridge_entry!(unum_format_double_currency_impl)),
    },
    crate::Export {
        name: "unum_parseDouble",
        ptr: crate::Ptr(crate::bridge_entry!(unum_parse_double_impl)),
    },
    crate::Export {
        name: "unum_parseDoubleCurrency",
        ptr: crate::Ptr(crate::bridge_entry!(unum_parse_double_currency_impl)),
    },
    crate::Export {
        name: "unum_getDoubleAttribute",
        ptr: crate::Ptr(crate::bridge_entry!(unum_get_double_attribute_impl)),
    },
    crate::Export {
        name: "unum_setDoubleAttribute",
        ptr: crate::Ptr(crate::bridge_entry!(unum_set_double_attribute_impl)),
    },
];

// ---------------------------------------------------------------------------
// Core UTF-16 string & memory operations (`u_str*`, `u_mem*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn u_strlen(s: *const u16) -> i32 {
    if s.is_null() {
        return 0;
    }
    let mut n = 0usize;
    while std::ptr::read_unaligned(s.add(n)) != 0 {
        n += 1;
    }
    n as i32
}

pub unsafe extern "win64" fn u_strcpy(dst: *mut u16, src: *const u16) -> *mut u16 {
    if dst.is_null() || src.is_null() {
        return dst;
    }
    let mut i = 0usize;
    loop {
        let u = std::ptr::read_unaligned(src.add(i));
        std::ptr::write_unaligned(dst.add(i), u);
        if u == 0 {
            break;
        }
        i += 1;
    }
    dst
}

pub unsafe extern "win64" fn u_strncpy(dst: *mut u16, src: *const u16, n: i32) -> *mut u16 {
    if dst.is_null() || src.is_null() || n <= 0 {
        return dst;
    }
    let lim = n as usize;
    let mut i = 0usize;
    while i < lim {
        let u = std::ptr::read_unaligned(src.add(i));
        std::ptr::write_unaligned(dst.add(i), u);
        i += 1;
        if u == 0 {
            break;
        }
    }
    while i < lim {
        std::ptr::write_unaligned(dst.add(i), 0u16);
        i += 1;
    }
    dst
}

pub unsafe extern "win64" fn u_strcat(dst: *mut u16, src: *const u16) -> *mut u16 {
    if dst.is_null() || src.is_null() {
        return dst;
    }
    let end = u_strlen(dst) as usize;
    u_strcpy(dst.add(end), src);
    dst
}

pub unsafe extern "win64" fn u_strncat(dst: *mut u16, src: *const u16, n: i32) -> *mut u16 {
    if dst.is_null() || src.is_null() || n <= 0 {
        return dst;
    }
    let end = u_strlen(dst) as usize;
    let lim = n as usize;
    let mut i = 0usize;
    while i < lim {
        let u = std::ptr::read_unaligned(src.add(i));
        if u == 0 {
            break;
        }
        std::ptr::write_unaligned(dst.add(end + i), u);
        i += 1;
    }
    std::ptr::write_unaligned(dst.add(end + i), 0u16);
    dst
}

pub unsafe extern "win64" fn u_strcmp(s1: *const u16, s2: *const u16) -> i32 {
    if s1 == s2 {
        return 0;
    }
    if s1.is_null() {
        return -1;
    }
    if s2.is_null() {
        return 1;
    }
    let mut i = 0usize;
    loop {
        let a = std::ptr::read_unaligned(s1.add(i));
        let b = std::ptr::read_unaligned(s2.add(i));
        if a != b {
            return (a as i32) - (b as i32);
        }
        if a == 0 {
            return 0;
        }
        i += 1;
    }
}

pub unsafe extern "win64" fn u_strncmp(s1: *const u16, s2: *const u16, n: i32) -> i32 {
    if n <= 0 || s1 == s2 {
        return 0;
    }
    if s1.is_null() {
        return -1;
    }
    if s2.is_null() {
        return 1;
    }
    for i in 0..n as usize {
        let a = std::ptr::read_unaligned(s1.add(i));
        let b = std::ptr::read_unaligned(s2.add(i));
        if a != b {
            return (a as i32) - (b as i32);
        }
        if a == 0 {
            return 0;
        }
    }
    0
}

pub unsafe extern "win64" fn u_strcasecmp(s1: *const u16, s2: *const u16, options: u32) -> i32 {
    let mut err = U_ZERO_ERROR;
    u_strCaseCompare(s1, -1, s2, -1, options, &mut err)
}

pub unsafe extern "win64" fn u_strncasecmp(
    s1: *const u16,
    s2: *const u16,
    n: i32,
    options: u32,
) -> i32 {
    if n <= 0 {
        return 0;
    }
    let Ok(a_len) = checked_terminated_len(s1, n as usize) else { return 0 };
    let Ok(b_len) = checked_terminated_len(s2, n as usize) else { return 0 };
    let mut err = U_ZERO_ERROR;
    u_strCaseCompare(s1, a_len as i32, s2, b_len as i32, options, &mut err)
}

// ICU strings may contain isolated surrogates. They are searchable code points
// in their own right, unlike a high/low pair, whose halves never match separately.
#[inline]
fn is_lead(u: u16) -> bool {
    (0xd800..=0xdbff).contains(&u)
}

#[inline]
fn is_trail(u: u16) -> bool {
    (0xdc00..=0xdfff).contains(&u)
}

#[inline]
fn join_surrogates(lead: u16, trail: u16) -> i32 {
    0x10000 + (((lead as i32) - 0xd800) << 10) + ((trail as i32) - 0xdc00)
}

// The caller ensures i < limit. For terminated text limit is usize::MAX,
// so the lookahead only happens when the current unit is non-NUL.
#[inline]
unsafe fn utf16_point(s: *const u16, i: usize, limit: usize) -> (i32, usize) {
    let first = s.add(i).read_unaligned();
    if is_lead(first) && i + 1 < limit {
        let second = s.add(i + 1).read_unaligned();
        if is_trail(second) {
            return (join_surrogates(first, second), 2);
        }
    }
    (first as i32, 1)
}

#[inline]
unsafe fn paired_unit(s: *const u16, i: usize, limit: usize, u: u16) -> bool {
    (is_lead(u) && i + 1 < limit && is_trail(s.add(i + 1).read_unaligned()))
        || (is_trail(u) && i != 0 && is_lead(s.add(i - 1).read_unaligned()))
}

unsafe fn compare_units(
    a: *const u16,
    len_a: usize,
    b: *const u16,
    len_b: usize,
    stop_at_nul: bool,
    code_point_order: bool,
) -> i32 {
    let len_a = if a.is_null() { 0 } else { len_a };
    let len_b = if b.is_null() { 0 } else { len_b };
    for i in 0..len_a.min(len_b) {
        let x = a.add(i).read_unaligned();
        let y = b.add(i).read_unaligned();
        if x != y {
            // Move unpaired surrogates and the high BMP before paired units.
            // This keeps the ordinary code-unit difference on the fast path.
            let mut diff = x as i32 - y as i32;
            if code_point_order && x >= 0xd800 && y >= 0xd800 {
                if !paired_unit(a, i, len_a, x) {
                    diff -= 0x2800;
                }
                if !paired_unit(b, i, len_b, y) {
                    diff += 0x2800;
                }
            }
            return diff;
        }
        if stop_at_nul && x == 0 {
            return 0;
        }
    }
    len_a.cmp(&len_b) as i32
}

pub unsafe extern "win64" fn u_strcmpCodePointOrder(s1: *const u16, s2: *const u16) -> i32 {
    compare_units(s1, usize::MAX, s2, usize::MAX, true, true)
}

pub unsafe extern "win64" fn u_strncmpCodePointOrder(
    s1: *const u16,
    s2: *const u16,
    n: i32,
) -> i32 {
    let limit = if n < 0 { usize::MAX } else { n as usize };
    compare_units(s1, limit, s2, limit, true, true)
}

pub unsafe extern "win64" fn u_strCompare(
    s1: *const u16,
    len1: i32,
    s2: *const u16,
    len2: i32,
    code_point_order: i8,
) -> i32 {
    if len1 < 0 && len2 < 0 {
        return compare_units(s1, usize::MAX, s2, usize::MAX, true, code_point_order != 0);
    }
    let len1 = if len1 < 0 { u_strlen(s1) } else { len1 };
    let len2 = if len2 < 0 { u_strlen(s2) } else { len2 };
    compare_units(
        s1,
        len1 as usize,
        s2,
        len2 as usize,
        false,
        code_point_order != 0,
    )
}

pub unsafe extern "win64" fn u_strCaseCompare(
    s1: *const u16,
    len1: i32,
    s2: *const u16,
    len2: i32,
    options: u32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return 0;
    }
    let (a, b) = match (checked_wide_input(s1, len1), checked_wide_input(s2, len2)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(code), _) | (_, Err(code)) => {
            write_err(status, code);
            return 0;
        }
    };
    if let Some(f) = icu_sym!(
        "u_strCaseCompare",
        unsafe extern "C" fn(*const u16, i32, *const u16, i32, u32, *mut i32) -> i32
    ) {
        let r = f(
            a.as_ptr(),
            a.len() as i32,
            b.as_ptr(),
            b.len() as i32,
            options,
            &mut err,
        );
        write_err(status, err);
        return r;
    }
    let fa = String::from_utf16_lossy(&a).to_lowercase();
    let fb = String::from_utf16_lossy(&b).to_lowercase();
    match fa.cmp(&fb) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

unsafe fn find_point(s: *const u16, limit: usize, c: i32, last: bool) -> *mut u16 {
    let mut found = std::ptr::null_mut();
    if s.is_null() || !(0..=0x10ffff).contains(&c) {
        return found;
    }
    let mut i = 0;
    while i < limit {
        let (cp, width) = utf16_point(s, i, limit);
        if cp == c {
            found = s.add(i).cast_mut();
            if !last {
                break;
            }
        }
        if limit == usize::MAX && cp == 0 {
            break;
        }
        i += width;
    }
    found
}

pub unsafe extern "win64" fn u_strchr(s: *const u16, c: u16) -> *mut u16 {
    u_strchr32(s, c as i32)
}

pub unsafe extern "win64" fn u_strrchr(s: *const u16, c: u16) -> *mut u16 {
    u_strrchr32(s, c as i32)
}

pub unsafe extern "win64" fn u_strchr32(s: *const u16, c: i32) -> *mut u16 {
    find_point(s, usize::MAX, c, false)
}

pub unsafe extern "win64" fn u_strrchr32(s: *const u16, c: i32) -> *mut u16 {
    find_point(s, usize::MAX, c, true)
}

// Match the delimiter set by code point, but report offsets in UTF-16 units.
unsafe fn span_units(s: *const u16, set: *const u16, include: bool) -> usize {
    let mut i = 0;
    if !s.is_null() && !set.is_null() {
        loop {
            let (cp, width) = utf16_point(s, i, usize::MAX);
            if cp == 0 || u_strchr32(set, cp).is_null() == include {
                break;
            }
            i += width;
        }
    }
    i
}

pub unsafe extern "win64" fn u_strspn(s: *const u16, set: *const u16) -> i32 {
    span_units(s, set, true) as i32
}

pub unsafe extern "win64" fn u_strcspn(s: *const u16, set: *const u16) -> i32 {
    span_units(s, set, false) as i32
}

pub unsafe extern "win64" fn u_strpbrk(s: *const u16, set: *const u16) -> *mut u16 {
    if s.is_null() || set.is_null() {
        return std::ptr::null_mut();
    }
    let p = s.add(span_units(s, set, false));
    if p.read_unaligned() == 0 {
        std::ptr::null_mut()
    } else {
        p.cast_mut()
    }
}

pub unsafe extern "win64" fn u_strtok_r(
    src: *mut u16,
    delim: *const u16,
    save_state: *mut *mut u16,
) -> *mut u16 {
    if save_state.is_null() || delim.is_null() {
        return std::ptr::null_mut();
    }
    let src = if src.is_null() {
        save_state.read_unaligned()
    } else {
        src
    };
    if src.is_null() {
        return std::ptr::null_mut();
    }
    let token = src.add(span_units(src, delim, true));
    if token.read_unaligned() == 0 {
        save_state.write_unaligned(std::ptr::null_mut());
        return std::ptr::null_mut();
    }
    let end = u_strpbrk(token, delim);
    if end.is_null() {
        save_state.write_unaligned(std::ptr::null_mut());
    } else {
        // ICU overwrites one UChar and resumes immediately after it, even
        // when the matched delimiter is a supplementary character.
        end.write_unaligned(0);
        save_state.write_unaligned(end.add(1));
    }
    token
}

pub unsafe extern "win64" fn u_strstr(s: *const u16, sub: *const u16) -> *mut u16 {
    if s.is_null() || sub.is_null() {
        return std::ptr::null_mut();
    }
    u_strFindFirst(s, -1, sub, -1)
}

pub unsafe extern "win64" fn u_strrstr(s: *const u16, sub: *const u16) -> *mut u16 {
    if s.is_null() || sub.is_null() {
        return std::ptr::null_mut();
    }
    u_strFindLast(s, -1, sub, -1)
}

unsafe fn find_substring(
    s: *const u16,
    len: i32,
    sub: *const u16,
    sub_len: i32,
    last: bool,
) -> *mut u16 {
    if s.is_null() || sub.is_null() || len < -1 || sub_len < -1 {
        return std::ptr::null_mut();
    }
    let m = if sub_len == -1 {
        u_strlen(sub)
    } else {
        sub_len
    } as usize;
    if m == 0 {
        return s.cast_mut();
    }
    if m == 1 {
        let limit = if len == -1 { usize::MAX } else { len as usize };
        return find_point(s, limit, sub.read_unaligned() as i32, last);
    }
    let n = if len == -1 { u_strlen(s) } else { len } as usize;
    if m > n {
        return std::ptr::null_mut();
    }
    let first = sub.read_unaligned();
    let check_start = is_trail(first);
    let check_end = is_lead(sub.add(m - 1).read_unaligned());
    let mut candidates = 0..=n - m;
    let matches = |&i: &usize| {
        s.add(i).read_unaligned() == first
            && !(check_start && i != 0 && is_lead(s.add(i - 1).read_unaligned()))
            && !(check_end && i + m < n && is_trail(s.add(i + m).read_unaligned()))
            && u_memcmp(s.add(i), sub, m as i32) == 0
    };
    let pos = if last {
        candidates.rfind(matches)
    } else {
        candidates.find(matches)
    };
    pos.map_or(std::ptr::null_mut(), |i| s.add(i).cast_mut())
}

pub unsafe extern "win64" fn u_strFindFirst(
    s: *const u16,
    len: i32,
    sub: *const u16,
    sub_len: i32,
) -> *mut u16 {
    find_substring(s, len, sub, sub_len, false)
}

pub unsafe extern "win64" fn u_strFindLast(
    s: *const u16,
    len: i32,
    sub: *const u16,
    sub_len: i32,
) -> *mut u16 {
    find_substring(s, len, sub, sub_len, true)
}

unsafe fn count_points(s: *const u16, len: i32, threshold: i32) -> i32 {
    if s.is_null() || len < -1 {
        return 0;
    }
    let limit = if len == -1 { usize::MAX } else { len as usize };
    let mut i = 0;
    let mut count = 0;
    while i < limit && count < threshold {
        let (cp, width) = utf16_point(s, i, limit);
        if len == -1 && cp == 0 {
            break;
        }
        count += 1;
        i += width;
    }
    count
}

pub unsafe extern "win64" fn u_countChar32(s: *const u16, len: i32) -> i32 {
    count_points(s, len, i32::MAX)
}

pub unsafe extern "win64" fn u_strHasMoreChar32Than(s: *const u16, len: i32, number: i32) -> i8 {
    if number < 0 {
        return 1;
    }
    if s.is_null() || len < -1 || (len >= 0 && len <= number) {
        return 0;
    }
    // Every code point occupies at most two UChars.
    if len > number.saturating_mul(2) {
        return 1;
    }
    (count_points(s, len, number.saturating_add(1)) > number) as i8
}

pub unsafe extern "win64" fn u_uastrcpy(dst: *mut u16, src: *const c_char) -> *mut u16 {
    conversion::u_uastrcpy(dst, src)
}

pub unsafe extern "win64" fn u_uastrncpy(dst: *mut u16, src: *const c_char, n: i32) -> *mut u16 {
    conversion::u_uastrncpy(dst, src, n)
}

pub unsafe extern "win64" fn u_austrcpy(dst: *mut c_char, src: *const u16) -> *mut c_char {
    conversion::u_austrcpy(dst, src)
}

pub unsafe extern "win64" fn u_austrncpy(dst: *mut c_char, src: *const u16, n: i32) -> *mut c_char {
    conversion::u_austrncpy(dst, src, n)
}

pub unsafe extern "win64" fn u_charsToUChars(cs: *const c_char, us: *mut u16, length: i32) {
    if cs.is_null() || us.is_null() || length <= 0 {
        return;
    }
    for i in 0..length as usize {
        let b = std::ptr::read_unaligned((cs as *const u8).add(i));
        std::ptr::write_unaligned(us.add(i), b as u16);
    }
}

pub unsafe extern "win64" fn u_UCharsToChars(us: *const u16, cs: *mut c_char, length: i32) {
    if cs.is_null() || us.is_null() || length <= 0 {
        return;
    }
    for i in 0..length as usize {
        let u = std::ptr::read_unaligned(us.add(i));
        std::ptr::write_unaligned((cs as *mut u8).add(i), (u & 0xFF) as u8);
    }
}

pub unsafe extern "win64" fn u_memcpy(dst: *mut u16, src: *const u16, count: i32) -> *mut u16 {
    if !dst.is_null() && !src.is_null() && count > 0 {
        std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, (count as usize) * 2);
    }
    dst
}

pub unsafe extern "win64" fn u_memmove(dst: *mut u16, src: *const u16, count: i32) -> *mut u16 {
    if !dst.is_null() && !src.is_null() && count > 0 {
        std::ptr::copy(src as *const u8, dst as *mut u8, (count as usize) * 2);
    }
    dst
}

pub unsafe extern "win64" fn u_memset(dst: *mut u16, c: u16, count: i32) -> *mut u16 {
    if !dst.is_null() && count > 0 {
        for i in 0..count as usize {
            std::ptr::write_unaligned(dst.add(i), c);
        }
    }
    dst
}

pub unsafe extern "win64" fn u_memcmp(buf1: *const u16, buf2: *const u16, count: i32) -> i32 {
    if count <= 0 || buf1 == buf2 {
        return 0;
    }
    if buf1.is_null() {
        return -1;
    }
    if buf2.is_null() {
        return 1;
    }
    for i in 0..count as usize {
        let a = std::ptr::read_unaligned(buf1.add(i));
        let b = std::ptr::read_unaligned(buf2.add(i));
        if a != b {
            return (a as i32) - (b as i32);
        }
    }
    0
}

pub unsafe extern "win64" fn u_memcmpCodePointOrder(
    s1: *const u16,
    s2: *const u16,
    count: i32,
) -> i32 {
    let n = count.max(0) as usize;
    compare_units(s1, n, s2, n, false, true)
}

pub unsafe extern "win64" fn u_memcasecmp(
    s1: *const u16,
    s2: *const u16,
    length: i32,
    options: u32,
) -> i32 {
    let mut err = U_ZERO_ERROR;
    u_strCaseCompare(s1, length, s2, length, options, &mut err)
}

pub unsafe extern "win64" fn u_memchr(s: *const u16, c: u16, count: i32) -> *mut u16 {
    u_memchr32(s, c as i32, count)
}

pub unsafe extern "win64" fn u_memrchr(s: *const u16, c: u16, count: i32) -> *mut u16 {
    u_memrchr32(s, c as i32, count)
}

pub unsafe extern "win64" fn u_memchr32(s: *const u16, c: i32, count: i32) -> *mut u16 {
    find_point(s, count.max(0) as usize, c, false)
}

pub unsafe extern "win64" fn u_memrchr32(s: *const u16, c: i32, count: i32) -> *mut u16 {
    find_point(s, count.max(0) as usize, c, true)
}

// ---------------------------------------------------------------------------
// Case conversion & UTF-8 / UTF-16 / UTF-32 transcoding
// ---------------------------------------------------------------------------

// See Wine 12.0-rc2 libs/icucommon/ustrcase.cpp and
// ustr_titlecase_brkiter.cpp (IBM and others, Unicode, Inc. and others,
// Unicode-DFS-2016). A short overlapping conversion must leave the input
// intact. Non-overlap preserves whatever prefix the ICU mapper produced.
unsafe fn case_output(
    dest: *mut u16,
    capacity: i32,
    src: *const u16,
    len: i32,
    err: &mut i32,
    map: impl FnOnce(*mut u16, &mut i32) -> i32,
) -> Result<i32, i32> {
    dates::output(dest, capacity, |out| {
        let n = map(out, err);
        if (u_failure(*err) || n > capacity)
            && overlapping_wide(src, len as usize, dest, capacity as usize)
        {
            std::ptr::copy_nonoverlapping(dest.cast::<u8>(), out.cast(), capacity as usize * 2);
        }
        n
    })
}

type MapCase = unsafe extern "C" fn(*mut u16, i32, *const u16, i32, *const c_char, *mut i32) -> i32;

unsafe fn map_case(
    dest: *mut u16,
    cap: i32,
    src: *const u16,
    len: i32,
    locale: *const c_char,
    status: *mut i32,
    map: Option<MapCase>,
) -> i32 {
    with_status(status, 0, |err| {
        let map = map.ok_or(U_UNSUPPORTED_ERROR)?;
        require(!src.is_null())?;
        let loc = locale::optional_locale(locale)?;
        let text = dates::input(src, len)?;
        let n = (text.len() - 1) as i32;
        case_output(dest, cap, src, n, err, |out, err| {
            map(out, cap, text.as_ptr(), n, loc, err)
        })
    })
}

pub unsafe extern "win64" fn u_strToUpper(
    dest: *mut u16,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    locale: *const c_char,
    status: *mut i32,
) -> i32 {
    map_case(
        dest,
        dest_cap,
        src,
        src_len,
        locale,
        status,
        icu_sym!("u_strToUpper", MapCase),
    )
}

pub unsafe extern "win64" fn u_strToLower(
    dest: *mut u16,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    locale: *const c_char,
    status: *mut i32,
) -> i32 {
    map_case(
        dest,
        dest_cap,
        src,
        src_len,
        locale,
        status,
        icu_sym!("u_strToLower", MapCase),
    )
}

// The title APIs temporarily attach a C++ UnicodeString to a supplied
// iterator. Its wrapper is stack-local in ustr_titlecase_brkiter.cpp.
// Keeping only the UTF-16 allocation alive is insufficient for a subsequent
// ubrk_last or clone. Rebind the same pinned source through the C text API
// and restore the final position reached by ustrcase_internalToTitle.
struct TitleBreak {
    bind: unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32),
    last: unsafe extern "C" fn(*mut c_void) -> i32,
}

impl TitleBreak {
    fn resolve() -> Result<Self, i32> {
        Ok(Self {
            bind: icu_sym!(
                "ubrk_setText",
                unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32)
            )
            .ok_or(U_UNSUPPORTED_ERROR)?,
            last: icu_sym!("ubrk_last", unsafe extern "C" fn(*mut c_void) -> i32)
                .ok_or(U_UNSUPPORTED_ERROR)?,
        })
    }

    unsafe fn rebind(&self, iter: *mut c_void, text: *const u16, n: i32) -> Result<(), i32> {
        let mut err = 0;
        (self.bind)(iter, text, n, &mut err);
        if u_failure(err) {
            return Err(err);
        }
        (self.last)(iter);
        Ok(())
    }
}

pub unsafe extern "win64" fn u_strToTitle(
    dest: *mut u16,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    title_iter: *mut c_void,
    locale: *const c_char,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let map = icu_sym!(
            "u_strToTitle",
            unsafe extern "C" fn(
                *mut u16,
                i32,
                *const u16,
                i32,
                *mut c_void,
                *const c_char,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(!src.is_null())?;
        let loc = locale::optional_locale(locale)?;
        let text = dates::input(src, src_len)?;
        let n = (text.len() - 1) as i32;
        let run = |out, err: &mut i32| map(out, dest_cap, text.as_ptr(), n, title_iter, loc, err);
        if title_iter.is_null() {
            return case_output(dest, dest_cap, src, n, err, run);
        }
        let mut registry = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
        let Some(BreakHandle::Native {
            _pinned_text,
            _pinned_utext,
            ..
        }) = registry.get_mut(&(title_iter as usize))
        else {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        };
        // The supplied break iterator is repositioned on the new text
        // before titlecasing, even for a short destination or preflight.
        let rebinder = TitleBreak::resolve()?;
        let result = case_output(dest, dest_cap, src, n, err, run)?;
        rebinder.rebind(title_iter, text.as_ptr(), n)?;
        *_pinned_text = std::sync::Arc::new(text);
        *_pinned_utext = None;
        Ok(result)
    })
}

pub unsafe extern "win64" fn u_strFoldCase(
    dest: *mut u16,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    options: u32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let fold = icu_sym!(
            "u_strFoldCase",
            unsafe extern "C" fn(*mut u16, i32, *const u16, i32, u32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(!src.is_null())?;
        let text = dates::input(src, src_len)?;
        let n = (text.len() - 1) as i32;
        case_output(dest, dest_cap, src, n, err, |out, err| {
            fold(out, dest_cap, text.as_ptr(), n, options, err)
        })
    })
}

// Streaming transcoding. Count the whole result even when the destination is
// short, without allocating based on an untrusted length or clipping the input.
struct Transcode<T> {
    dest: *mut T,
    capacity: usize,
    needed: usize,
    subchar: i32,
    substitutions: usize,
}

impl<T: Copy> Transcode<T> {
    unsafe fn push(&mut self, unit: T) {
        if self.needed < self.capacity {
            self.dest.add(self.needed).write_unaligned(unit);
        }
        self.needed += 1;
    }

    fn substitute(&mut self) -> Result<i32, i32> {
        if self.subchar < 0 {
            return Err(U_INVALID_CHAR_FOUND);
        }
        self.substitutions += 1;
        Ok(self.subchar)
    }
}

impl Transcode<u16> {
    unsafe fn push_point(&mut self, cp: i32) {
        if cp > 0xffff {
            self.push((0xd7c0 + (cp >> 10)) as u16);
            self.push(0xdc00 | (cp as u16 & 0x3ff));
        } else {
            self.push(cp as u16);
        }
    }
}

unsafe fn transcode<T: Copy + Default, S: Copy + Default + PartialEq>(
    dest: *mut T,
    cap: i32,
    out_len: *mut i32,
    src: *const S,
    src_len: i32,
    subchar: i32,
    num_subs: *mut i32,
    status: *mut i32,
    convert: impl FnOnce(&mut Transcode<T>, usize) -> Result<(), i32>,
) -> *mut T {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return std::ptr::null_mut();
    }
    if cap < 0
        || !text_span(dest, cap as usize, true)
        || (!out_len.is_null() && !text_span(out_len, 1, true))
        || (!num_subs.is_null() && !text_span(num_subs, 1, true))
        || src_len < -1
        || (src.is_null() && src_len != 0)
        || subchar > 0x10ffff
        || (0xd800..=0xdfff).contains(&subchar)
    {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null_mut();
    }
    let limit = match checked_text_len(src, src_len) {
        Ok(n) => n,
        Err(code) => {
            write_err(status, code);
            return std::ptr::null_mut();
        }
    };
    if !num_subs.is_null() {
        num_subs.write_unaligned(0);
    }
    let mut output = Transcode {
        dest,
        capacity: cap as usize,
        needed: 0,
        subchar,
        substitutions: 0,
    };
    if let Err(code) = convert(&mut output, limit) {
        write_err(status, code);
        return std::ptr::null_mut();
    }
    let Ok(needed) = i32::try_from(output.needed) else {
        write_err(status, U_INDEX_OUTOFBOUNDS_ERROR);
        return std::ptr::null_mut();
    };
    if !out_len.is_null() {
        out_len.write_unaligned(needed);
    }
    if !num_subs.is_null() {
        num_subs.write_unaligned(output.substitutions as i32);
    }
    if needed > cap {
        err = U_BUFFER_OVERFLOW_ERROR;
    } else if needed == cap {
        err = U_STRING_NOT_TERMINATED_WARNING;
    } else {
        dest.add(output.needed).write_unaligned(T::default());
        if err == U_STRING_NOT_TERMINATED_WARNING {
            err = U_ZERO_ERROR;
        }
    }
    write_err(status, err);
    dest
}

// The caller handles ASCII. This also encodes individual surrogate code units
// and NUL in the two- and three-byte forms used by Java's modified UTF-8.
fn encode_multibyte(cp: i32, buf: &mut [u8; 4]) -> usize {
    let width = if cp <= 0x7ff {
        2
    } else if cp <= 0xffff {
        3
    } else {
        4
    };
    let mut value = cp;
    for i in (1..width).rev() {
        buf[i] = 0x80 | (value as u8 & 0x3f);
        value >>= 6;
    }
    buf[0] = [0, 0, 0xc0, 0xe0, 0xf0][width] | value as u8;
    width
}

// Return the code point (or -1) and the number of bytes in the maximal
// well-formed prefix including the lead. A bad continuation is never consumed.
unsafe fn decode_utf8_tail(
    lead: u8,
    tail: *const u8,
    available: usize,
    allow_surrogates: bool,
) -> (i32, usize) {
    let (mut value, width) = match lead {
        0xc2..=0xdf => (lead & 0x1f, 2),
        0xe0..=0xef => (lead & 0x0f, 3),
        0xf0..=0xf4 => (lead & 7, 4),
        _ => return (-1, 1),
    };
    let mut cp = value as i32;
    for i in 0..width - 1 {
        if i >= available {
            return (-1, i + 1);
        }
        value = tail.add(i).read_unaligned();
        if !(0x80..=0xbf).contains(&value)
            || (i == 0
                && ((lead == 0xe0 && value < 0xa0)
                    || (lead == 0xed && value >= 0xa0 && !allow_surrogates)
                    || (lead == 0xf0 && value < 0x90)
                    || (lead == 0xf4 && value >= 0x90)))
        {
            return (-1, i + 1);
        }
        cp = (cp << 6) | (value & 0x3f) as i32;
    }
    (cp, width)
}

unsafe fn decode_java_tail(lead: u8, tail: *const u8, available: usize) -> (i32, usize) {
    // DataInput.readUTF accepts structurally complete two- and three-byte
    // sequences including overlong forms and encoded UTF-16 surrogates.
    if (0xc0..=0xef).contains(&lead) && available != 0 {
        let b1 = tail.read_unaligned();
        if (0x80..=0xbf).contains(&b1) {
            if lead <= 0xdf {
                return ((((lead & 31) as i32) << 6) | (b1 & 63) as i32, 2);
            }
            if available > 1 {
                let b2 = tail.add(1).read_unaligned();
                if (0x80..=0xbf).contains(&b2) {
                    let cp =
                        (((lead & 15) as i32) << 12) | (((b1 & 63) as i32) << 6) | (b2 & 63) as i32;
                    return (cp, 3);
                }
            }
        }
    }
    // An otherwise valid four-byte sequence is one illegal Java sequence.
    let (_, width) = decode_utf8_tail(lead, tail, available, false);
    (-1, width)
}

unsafe fn encode_utf8_string(
    output: &mut Transcode<c_char>,
    src: *const u16,
    limit: usize,
    java: bool,
) -> Result<(), i32> {
    let mut i = 0;
    while i < limit {
        let (mut cp, width) = if java {
            (src.add(i).read_unaligned() as i32, 1)
        } else {
            utf16_point(src, i, limit)
        };
        i += width;
        if !java && (0xd800..=0xdfff).contains(&cp) {
            cp = output.substitute()?;
        }
        if cp < 0x80 && !(java && cp == 0) {
            output.push(cp as c_char);
        } else {
            let mut bytes = [0; 4];
            let n = encode_multibyte(cp, &mut bytes);
            if output.needed + n <= output.capacity {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    output.dest.add(output.needed).cast::<u8>(),
                    n,
                );
            }
            output.needed += n;
        }
    }
    Ok(())
}

unsafe fn decode_utf8_string(
    output: &mut Transcode<u16>,
    src: *const u8,
    limit: usize,
    java: bool,
) -> Result<(), i32> {
    let mut i = 0;
    while i < limit {
        let lead = src.add(i).read_unaligned();
        if lead < 0x80 {
            output.push(lead as u16);
            i += 1;
            continue;
        }
        let tail = src.add(i + 1);
        let remaining = limit - i - 1;
        let (cp, width) = if java {
            decode_java_tail(lead, tail, remaining)
        } else {
            decode_utf8_tail(lead, tail, remaining, false)
        };
        i += width;
        if cp < 0 {
            let replacement = output.substitute()?;
            if java && output.needed >= output.capacity {
                // The Java converter counts one UChar per remaining illegal
                // sequence in its preflight pass, even for a non-BMP subchar.
                output.needed += 1;
            } else {
                output.push_point(replacement);
            }
        } else {
            output.push_point(cp);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn u_strToUTF8WithSub(
    dest: *mut c_char,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    subchar: i32,
    p_num_subs: *mut i32,
    status: *mut i32,
) -> *mut c_char {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        subchar,
        p_num_subs,
        status,
        |out, limit| encode_utf8_string(out, src, limit, false),
    )
}

pub unsafe extern "win64" fn u_strToUTF8(
    dest: *mut c_char,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> *mut c_char {
    u_strToUTF8WithSub(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        -1,
        std::ptr::null_mut(),
        status,
    )
}

pub unsafe extern "win64" fn u_strToJavaModifiedUTF8(
    dest: *mut c_char,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> *mut c_char {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        -1,
        std::ptr::null_mut(),
        status,
        |out, limit| encode_utf8_string(out, src, limit, true),
    )
}

pub unsafe extern "win64" fn u_strFromUTF8WithSub(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const c_char,
    src_len: i32,
    subchar: i32,
    p_num_subs: *mut i32,
    status: *mut i32,
) -> *mut u16 {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        subchar,
        p_num_subs,
        status,
        |out, limit| decode_utf8_string(out, src.cast(), limit, false),
    )
}

pub unsafe extern "win64" fn u_strFromUTF8(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const c_char,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    u_strFromUTF8WithSub(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        -1,
        std::ptr::null_mut(),
        status,
    )
}

pub unsafe extern "win64" fn u_strFromJavaModifiedUTF8WithSub(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const c_char,
    src_len: i32,
    subchar: i32,
    p_num_subs: *mut i32,
    status: *mut i32,
) -> *mut u16 {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        subchar,
        p_num_subs,
        status,
        |out, limit| decode_utf8_string(out, src.cast(), limit, true),
    )
}

pub unsafe extern "win64" fn u_strFromUTF8Lenient(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const c_char,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        -1,
        std::ptr::null_mut(),
        status,
        |out, limit| {
            // Counted lenient input requires one available UChar per byte.
            if src_len > dest_cap {
                if !p_dest_len.is_null() {
                    p_dest_len.write_unaligned(src_len);
                }
                return Err(U_BUFFER_OVERFLOW_ERROR);
            }
            let src = src.cast::<u8>();
            let mut i = 0;
            while i < limit {
                let lead = src.add(i).read_unaligned();
                i += 1;
                // Deliberately skip shortest-form, continuation and scalar
                // validation here only. Truncated sequences still stop safely.
                let (mut cp, width) = match lead {
                    0..=0xbf => (lead as i32, 1),
                    0xc0..=0xdf => ((lead - 0xc0) as i32, 2),
                    0xe0..=0xef => ((lead - 0xe0) as i32, 3),
                    _ => ((lead - 0xf0) as i32, 4),
                };
                for _ in 1..width {
                    if i == limit {
                        out.push(0xfffd);
                        return Ok(());
                    }
                    cp = (cp << 6) + src.add(i).read_unaligned() as i32 - 0x80;
                    i += 1;
                }
                if width == 4 {
                    out.push((0xd7c0 + (cp >> 10)) as u16);
                    out.push(0xdc00 | (cp as u16 & 0x3ff));
                } else {
                    out.push(cp as u16);
                }
            }
            Ok(())
        },
    )
}

pub unsafe extern "win64" fn u_strToUTF32WithSub(
    dest: *mut i32,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    subchar: i32,
    p_num_subs: *mut i32,
    status: *mut i32,
) -> *mut i32 {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        subchar,
        p_num_subs,
        status,
        |out, limit| {
            let mut i = 0;
            while i < limit {
                let (mut cp, width) = utf16_point(src, i, limit);
                if (0xd800..=0xdfff).contains(&cp) {
                    cp = out.substitute()?;
                }
                out.push(cp);
                i += width;
            }
            Ok(())
        },
    )
}

pub unsafe extern "win64" fn u_strToUTF32(
    dest: *mut i32,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> *mut i32 {
    u_strToUTF32WithSub(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        -1,
        std::ptr::null_mut(),
        status,
    )
}

pub unsafe extern "win64" fn u_strFromUTF32WithSub(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const i32,
    src_len: i32,
    subchar: i32,
    p_num_subs: *mut i32,
    status: *mut i32,
) -> *mut u16 {
    transcode(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        subchar,
        p_num_subs,
        status,
        |out, limit| {
            let mut skipped = 0;
            for i in 0..limit {
                let mut cp = src.add(i).read_unaligned();
                if char::from_u32(cp as u32).is_none() {
                    cp = out.substitute()?;
                }
                // ICU's UTF-32 converter commits pairs atomically. If there is
                // one slot left, a later BMP character can still fill it.
                if cp > 0xffff && out.needed + 1 == out.capacity {
                    skipped += 2;
                } else {
                    out.push_point(cp);
                }
            }
            out.needed += skipped;
            Ok(())
        },
    )
}

pub unsafe extern "win64" fn u_strFromUTF32(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const i32,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    u_strFromUTF32WithSub(
        dest,
        dest_cap,
        p_dest_len,
        src,
        src_len,
        -1,
        std::ptr::null_mut(),
        status,
    )
}

pub unsafe extern "win64" fn u_strToWCS(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    let mut err = read_err(status);
    if u_failure(err) {
        return dest;
    }
    // On Windows wchar_t == UChar (UTF-16LE).
    let units = read_u16_aligned(src, src_len);
    let n = write_u16_icu(dest, dest_cap, &units, &mut err);
    if !p_dest_len.is_null() {
        std::ptr::write_unaligned(p_dest_len, n);
    }
    write_err(status, err);
    dest
}

pub unsafe extern "win64" fn u_strFromWCS(
    dest: *mut u16,
    dest_cap: i32,
    p_dest_len: *mut i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> *mut u16 {
    u_strToWCS(dest, dest_cap, p_dest_len, src, src_len, status)
}

// ---------------------------------------------------------------------------
// Character classification, case mapping, properties, version, errors
// ---------------------------------------------------------------------------

#[inline]
fn char_pred_fallback(c: i32, pred: fn(char) -> bool) -> i8 {
    match char::from_u32(c as u32) {
        Some(ch) if pred(ch) => 1,
        _ => 0,
    }
}

pub unsafe extern "win64" fn u_isalpha(c: i32) -> i8 {
    icu_sym!("u_isalpha", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_alphabetic), |f| f(c))
}

pub unsafe extern "win64" fn u_isdigit(c: i32) -> i8 {
    icu_sym!("u_isdigit", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch.is_ascii_digit()), |f| f(c))
}

pub unsafe extern "win64" fn u_isalnum(c: i32) -> i8 {
    icu_sym!("u_isalnum", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_alphanumeric), |f| f(c))
}

pub unsafe extern "win64" fn u_isspace(c: i32) -> i8 {
    icu_sym!("u_isspace", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_whitespace), |f| f(c))
}

pub unsafe extern "win64" fn u_isWhitespace(c: i32) -> i8 {
    icu_sym!("u_isWhitespace", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_whitespace), |f| f(c))
}

pub unsafe extern "win64" fn u_isUWhiteSpace(c: i32) -> i8 {
    icu_sym!("u_isUWhiteSpace", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_whitespace), |f| f(c))
}

pub unsafe extern "win64" fn u_islower(c: i32) -> i8 {
    icu_sym!("u_islower", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_lowercase), |f| f(c))
}

pub unsafe extern "win64" fn u_isupper(c: i32) -> i8 {
    icu_sym!("u_isupper", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_uppercase), |f| f(c))
}

pub unsafe extern "win64" fn u_istitle(c: i32) -> i8 {
    icu_sym!("u_istitle", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |_| false), |f| f(c))
}

pub unsafe extern "win64" fn u_isxdigit(c: i32) -> i8 {
    icu_sym!("u_isxdigit", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch.is_ascii_hexdigit()), |f| f(c))
}

pub unsafe extern "win64" fn u_ispunct(c: i32) -> i8 {
    icu_sym!("u_ispunct", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch.is_ascii_punctuation()), |f| f(c))
}

pub unsafe extern "win64" fn u_isprint(c: i32) -> i8 {
    icu_sym!("u_isprint", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| !ch.is_control()), |f| f(c))
}

pub unsafe extern "win64" fn u_isgraph(c: i32) -> i8 {
    icu_sym!("u_isgraph", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| !ch.is_control() && !ch.is_whitespace()), |f| f(c))
}

pub unsafe extern "win64" fn u_iscntrl(c: i32) -> i8 {
    icu_sym!("u_iscntrl", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_control), |f| f(c))
}

pub unsafe extern "win64" fn u_isblank(c: i32) -> i8 {
    icu_sym!("u_isblank", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch == ' ' || ch == '\t'), |f| f(c))
}

pub unsafe extern "win64" fn u_isdefined(c: i32) -> i8 {
    icu_sym!("u_isdefined", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |_| true), |f| f(c))
}

pub unsafe extern "win64" fn u_isbase(c: i32) -> i8 {
    icu_sym!("u_isbase", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| !ch.is_control()), |f| f(c))
}

pub unsafe extern "win64" fn u_isISOControl(c: i32) -> i8 {
    icu_sym!("u_isISOControl", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_control), |f| f(c))
}

pub unsafe extern "win64" fn u_isUAlphabetic(c: i32) -> i8 {
    icu_sym!("u_isUAlphabetic", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_alphabetic), |f| f(c))
}

pub unsafe extern "win64" fn u_isULowercase(c: i32) -> i8 {
    icu_sym!("u_isULowercase", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_lowercase), |f| f(c))
}

pub unsafe extern "win64" fn u_isUUppercase(c: i32) -> i8 {
    icu_sym!("u_isUUppercase", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_uppercase), |f| f(c))
}

pub unsafe extern "win64" fn u_isIDStart(c: i32) -> i8 {
    icu_sym!("u_isIDStart", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch.is_alphabetic() || ch == '_'), |f| f(c))
}

pub unsafe extern "win64" fn u_isIDPart(c: i32) -> i8 {
    icu_sym!("u_isIDPart", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, |ch| ch.is_alphanumeric() || ch == '_'), |f| f(c))
}

pub unsafe extern "win64" fn u_isIDIgnorable(c: i32) -> i8 {
    icu_sym!("u_isIDIgnorable", unsafe extern "C" fn(i32) -> i8)
        .map_or_else(|| char_pred_fallback(c, char::is_control), |f| f(c))
}

pub unsafe extern "win64" fn u_isMirrored(c: i32) -> i8 {
    icu_sym!("u_isMirrored", unsafe extern "C" fn(i32) -> i8).map_or_else(
        || char_pred_fallback(c, |ch| matches!(ch, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>')),
        |f| f(c),
    )
}

pub unsafe extern "win64" fn u_tolower(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_tolower", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    char::from_u32(c as u32)
        .and_then(|ch| ch.to_lowercase().next())
        .map_or(c, |ch| ch as i32)
}

pub unsafe extern "win64" fn u_toupper(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_toupper", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    char::from_u32(c as u32)
        .and_then(|ch| ch.to_uppercase().next())
        .map_or(c, |ch| ch as i32)
}

pub unsafe extern "win64" fn u_totitle(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_totitle", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    u_toupper(c)
}

pub unsafe extern "win64" fn u_foldCase(c: i32, options: u32) -> i32 {
    if let Some(f) = icu_sym!("u_foldCase", unsafe extern "C" fn(i32, u32) -> i32) {
        return f(c, options);
    }
    u_tolower(c)
}

pub unsafe extern "win64" fn u_charType(c: i32) -> i8 {
    if let Some(f) = icu_sym!("u_charType", unsafe extern "C" fn(i32) -> i8) {
        return f(c);
    }
    let Some(ch) = char::from_u32(c as u32) else {
        return 0; // U_UNASSIGNED
    };
    if ch.is_uppercase() {
        1 // U_UPPERCASE_LETTER
    } else if ch.is_lowercase() {
        2 // U_LOWERCASE_LETTER
    } else if ch.is_alphabetic() {
        5 // U_OTHER_LETTER
    } else if ch.is_ascii_digit() {
        9 // U_DECIMAL_DIGIT_NUMBER
    } else if ch == ' ' {
        12 // U_SPACE_SEPARATOR
    } else if ch.is_control() {
        15 // U_CONTROL_CHAR
    } else if ch.is_ascii_punctuation() {
        23 // U_OTHER_PUNCTUATION
    } else {
        0
    }
}

pub unsafe extern "win64" fn u_charDirection(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_charDirection", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    0 // U_LEFT_TO_RIGHT
}

pub unsafe extern "win64" fn u_charDigitValue(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_charDigitValue", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    char::from_u32(c as u32)
        .and_then(|ch| ch.to_digit(10))
        .map_or(-1, |d| d as i32)
}

pub unsafe extern "win64" fn u_digit(ch: i32, radix: i8) -> i32 {
    if let Some(f) = icu_sym!("u_digit", unsafe extern "C" fn(i32, i8) -> i32) {
        return f(ch, radix);
    }
    if !(2..=36).contains(&radix) {
        return -1;
    }
    char::from_u32(ch as u32)
        .and_then(|c| c.to_digit(radix as u32))
        .map_or(-1, |d| d as i32)
}

pub unsafe extern "win64" fn u_forDigit(digit: i32, radix: i8) -> i32 {
    if let Some(f) = icu_sym!("u_forDigit", unsafe extern "C" fn(i32, i8) -> i32) {
        return f(digit, radix);
    }
    if !(2..=36).contains(&radix) || digit < 0 || digit >= radix as i32 {
        return 0;
    }
    char::from_digit(digit as u32, radix as u32).map_or(0, |c| c as i32)
}

pub unsafe extern "win64" fn u_charMirror(c: i32) -> i32 {
    if let Some(f) = icu_sym!("u_charMirror", unsafe extern "C" fn(i32) -> i32) {
        return f(c);
    }
    match char::from_u32(c as u32) {
        Some('(') => ')' as i32,
        Some(')') => '(' as i32,
        Some('[') => ']' as i32,
        Some(']') => '[' as i32,
        Some('{') => '}' as i32,
        Some('}') => '{' as i32,
        Some('<') => '>' as i32,
        Some('>') => '<' as i32,
        _ => c,
    }
}

pub unsafe extern "win64" fn u_getCombiningClass(c: i32) -> u8 {
    if let Some(f) = icu_sym!("u_getCombiningClass", unsafe extern "C" fn(i32) -> u8) {
        return f(c);
    }
    0
}

pub unsafe extern "win64" fn u_hasBinaryProperty(c: i32, which: i32) -> i8 {
    if let Some(f) = icu_sym!("u_hasBinaryProperty", unsafe extern "C" fn(i32, i32) -> i8) {
        return f(c, which);
    }
    0
}

pub unsafe extern "win64" fn u_getIntPropertyValue(c: i32, which: i32) -> i32 {
    if let Some(f) = icu_sym!(
        "u_getIntPropertyValue",
        unsafe extern "C" fn(i32, i32) -> i32
    ) {
        return f(c, which);
    }
    0
}

// Width and grapheme boundaries have no reliable scalar-only fallback.
// Callers fitting text into a fixed number of display cells must be able
// to distinguish missing host support from a legitimate zero property.
pub(super) fn has_console_layout() -> bool {
    icu_sym!("u_charType", unsafe extern "C" fn(i32) -> i8).is_some()
        && icu_sym!("u_getIntPropertyValue", unsafe extern "C" fn(i32, i32) -> i32).is_some()
        && icu_sym!("u_hasBinaryProperty", unsafe extern "C" fn(i32, i32) -> i8).is_some()
        && icu_sym!(
            "ubrk_open",
            unsafe extern "C" fn(i32, *const c_char, *const u16, i32, *mut i32) -> *mut c_void
        )
        .is_some()
        && icu_sym!("ubrk_isBoundary", unsafe extern "C" fn(*mut c_void, i32) -> i8).is_some()
        && icu_sym!("ubrk_preceding", unsafe extern "C" fn(*mut c_void, i32) -> i32).is_some()
}

// Property aliases and integer maps. The names and value domains are data
// from the same Unicode version that supplies u_getIntPropertyValue.
fn property_limits(which: i32) -> (i32, i32) {
    if (0..=64).contains(&which) {
        // The binary selectors through Extended_Pictographic in Wine's
        // UProperty are all boolean. Newer selectors depend on host data.
        return (0, 1);
    }
    if !(0..0x2000).contains(&which) {
        return (0, -1);
    }
    let Some(maximum) = icu_sym!("u_getIntPropertyMaxValue", unsafe extern "C" fn(i32) -> i32)
    else {
        return (0, -1);
    };
    let Some(minimum) = icu_sym!("u_getIntPropertyMinValue", unsafe extern "C" fn(i32) -> i32)
    else {
        return (0, -1);
    };
    unsafe { (minimum(which), maximum(which)) }
}

pub unsafe extern "win64" fn u_getIntPropertyMinValue(which: i32) -> i32 {
    property_limits(which).0
}

pub unsafe extern "win64" fn u_getIntPropertyMaxValue(which: i32) -> i32 {
    property_limits(which).1
}

// UAX #44 loose matching ignores ASCII whitespace, hyphen, underscore and
// case. Keep invariant bytes separate from the guest's active ANSI code page.
unsafe fn property_alias(src: *const c_char) -> Option<Vec<u8>> {
    if checked_text_len(src, -1).is_err() {
        return None;
    }
    let mut alias = Vec::new();
    let mut s = src.cast::<u8>();
    loop {
        let b = s.read_unaligned();
        s = s.add(1);
        match b {
            0 if alias.is_empty() => return None,
            0 => {
                alias.try_reserve(1).ok()?;
                alias.push(0);
                return Some(alias);
            }
            b' ' | b'\t'..=b'\r' | b'-' | b'_' => continue,
            0x80..=0xff => return None,
            _ => {
                alias.try_reserve(1).ok()?;
                alias.push(b.to_ascii_lowercase());
            }
        }
    }
}

pub unsafe extern "win64" fn u_getPropertyEnum(alias: *const c_char) -> i32 {
    let Some(alias) = property_alias(alias) else {
        return -1;
    };
    let Some(lookup) = icu_sym!(
        "u_getPropertyEnum",
        unsafe extern "C" fn(*const c_char) -> i32
    ) else {
        return -1;
    };
    lookup(alias.as_ptr().cast())
}

pub unsafe extern "win64" fn u_getPropertyValueEnum(which: i32, alias: *const c_char) -> i32 {
    if which < 0 {
        return -1;
    }
    let Some(alias) = property_alias(alias) else {
        return -1;
    };
    let Some(lookup) = icu_sym!(
        "u_getPropertyValueEnum",
        unsafe extern "C" fn(i32, *const c_char) -> i32
    ) else {
        return -1;
    };
    lookup(which, alias.as_ptr().cast())
}

// These invariant names are static ICU data, with the lifetime of the
// process-wide library. Higher name choices can select additional aliases.
pub unsafe extern "win64" fn u_getPropertyName(which: i32, choice: i32) -> *const c_char {
    if which < 0 || choice < 0 {
        return std::ptr::null();
    }
    let Some(name) = icu_sym!(
        "u_getPropertyName",
        unsafe extern "C" fn(i32, i32) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    name(which, choice)
}

pub unsafe extern "win64" fn u_getPropertyValueName(
    which: i32,
    value: i32,
    choice: i32,
) -> *const c_char {
    // General_Category_Mask has sparse, grouped values. It must not be
    // rejected based on the maximum enumerated General_Category value.
    if which < 0 || value < 0 || choice < 0 {
        return std::ptr::null();
    }
    let Some(name) = icu_sym!(
        "u_getPropertyValueName",
        unsafe extern "C" fn(i32, i32, i32) -> *const c_char
    ) else {
        return std::ptr::null();
    };
    name(which, value, choice)
}

// Integer maps belong to ICU. Accept only immutable maps obtained through
// this API, and release the registry lock before invoking a guest filter.
fn property_maps() -> &'static Mutex<HashMap<usize, i32>> {
    static MAPS: OnceLock<Mutex<HashMap<usize, i32>>> = OnceLock::new();
    MAPS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn property_of_map(map: *const c_void) -> Option<i32> {
    property_maps()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(map as usize))
        .copied()
}

pub unsafe extern "win64" fn u_getIntPropertyMap(which: i32, status: *mut i32) -> *const c_void {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return std::ptr::null();
    }
    if !(0x1000..0x2000).contains(&which) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null();
    }
    let Some(open) = icu_sym!(
        "u_getIntPropertyMap",
        unsafe extern "C" fn(i32, *mut i32) -> *const c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null();
    };
    let map = open(which, &mut err);
    if !map.is_null() && !u_failure(err) {
        property_maps()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(map as usize, which);
    }
    write_err(status, err);
    map
}

pub unsafe extern "win64" fn ucpmap_get(map: *const c_void, c: i32) -> u32 {
    let Some(which) = property_of_map(map) else {
        return 0;
    };
    if (0..=0x10ffff).contains(&c) {
        return u_getIntPropertyValue(c, which) as u32;
    }
    // The error value is property-dependent, for example USCRIPT_UNKNOWN
    // rather than USCRIPT_COMMON for an out-of-range script query.
    let Some(get) = icu_sym!(
        "ucpmap_get",
        unsafe extern "C" fn(*const c_void, i32) -> u32
    ) else {
        return 0;
    };
    get(map, c)
}

#[derive(Clone, Copy)]
struct PropertyFilter {
    callback: usize,
    context: *const c_void,
}

unsafe extern "C" fn filter_property(data: *const c_void, value: u32) -> u32 {
    let guest = data.cast::<PropertyFilter>().read_unaligned();
    if !valid_callback(guest.callback) {
        return value;
    }
    crate::call_guest8(
        guest.callback,
        guest.context as u64,
        value as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as u32
}

pub unsafe extern "win64" fn ucpmap_getRange(
    map: *const c_void,
    start: i32,
    option: i32,
    surrogate_value: u32,
    filter: usize,
    context: *const c_void,
    value: *mut u32,
) -> i32 {
    if !(0..=0x10ffff).contains(&start)
        || property_of_map(map).is_none()
        || (filter != 0 && !valid_callback(filter))
        || optional_output(value).is_err()
    {
        return -1;
    }
    type Filter = unsafe extern "C" fn(*const c_void, u32) -> u32;
    let Some(get_range) = icu_sym!(
        "ucpmap_getRange",
        unsafe extern "C" fn(
            *const c_void,
            i32,
            i32,
            u32,
            Option<Filter>,
            *const c_void,
            *mut u32,
        ) -> i32
    ) else {
        return -1;
    };
    let adapter = PropertyFilter {
        callback: filter,
        context,
    };
    let mut result = 0;
    let end = get_range(
        map,
        start,
        option,
        surrogate_value,
        (filter != 0).then_some(filter_property as Filter),
        std::ptr::addr_of!(adapter).cast(),
        &mut result,
    );
    if end >= start && !value.is_null() {
        if !text_span(value, 1, true) {
            return -1;
        }
        value.write_unaligned(result);
    }
    end
}

// Native Unicode data transforms require aligned input. Unlike convenience
// readers for diagnostics, these operations must never silently truncate text.
// Check each mapped region, including a final unaligned unit that straddles
// a guard page. A readable VM mapping can extend past a guest heap block.
// As with VirtualQuery the caller must keep its mapping alive during the call.
pub(super) unsafe fn text_span<T>(src: *const T, count: usize, write: bool) -> bool {
    if count == 0 {
        return true;
    }
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    !src.is_null()
        && bytes <= isize::MAX as usize
        && (src as usize).checked_add(bytes).is_some()
        && crate::kernel32::memory::inaccessible(src as usize, bytes, write).is_none()
        && crate::heap::size(src.cast_mut().cast()).is_none_or(|size| bytes <= size)
}

// Guest code can be backed by a non-executable host mapping. The installed
// dispatcher resolves those VAs. In native-only use, call_guest8 invokes the
// supplied address directly and requires an executable host page.
pub(super) fn valid_callback(address: usize) -> bool {
    address != 0
        && !crate::is_unregistered_host_text(address)
        && (crate::has_guest_dispatcher()
            || crate::kernel32::memory::query(address)
                .is_some_and(|region| region.protect & 0xf0 != 0))
}

// Stage unaligned status on the host stack. Positive errors are sticky,
// negative warnings must reach the native API, and on a prior failure we
// must not even inspect the other guest pointers.
unsafe fn with_status<T>(
    status: *mut i32,
    failure: T,
    perform: impl FnOnce(&mut i32) -> Result<T, i32>,
) -> T {
    let mut err = read_err(status);
    if u_failure(err) {
        return failure;
    }
    let value = perform(&mut err).unwrap_or_else(|code| {
        err = code;
        failure
    });
    write_err(status, err);
    value
}

fn require(valid: bool) -> Result<(), i32> {
    valid.then_some(()).ok_or(U_ILLEGAL_ARGUMENT_ERROR)
}

unsafe fn output<T>(ptr: *mut T, capacity: i32) -> Result<(), i32> {
    require(capacity >= 0 && text_span(ptr, capacity as usize, true))
}

unsafe fn optional_output<T>(ptr: *mut T) -> Result<(), i32> {
    require(ptr.is_null() || text_span(ptr, 1, true))
}

// A few ICU lookups return the original key on a miss. Validate it in
// place so those results keep the caller's lifetime and pointer identity.
unsafe fn required_name(ptr: *const c_char) -> Result<*const c_char, i32> {
    checked_text_len(ptr, -1)?;
    Ok(ptr)
}

unsafe fn optional_name(ptr: *const c_char) -> Result<*const c_char, i32> {
    if ptr.is_null() {
        Ok(ptr)
    } else {
        required_name(ptr)
    }
}

pub(super) unsafe fn checked_terminated_len<T: Copy + Default + PartialEq>(
    src: *const T,
    max: usize,
) -> Result<usize, i32> {
    if max == 0 {
        return Ok(0);
    }
    if !text_span(src, 1, false) {
        return Err(U_ILLEGAL_ARGUMENT_ERROR);
    }
    let width = std::mem::size_of::<T>();
    let limit =
        crate::heap::size(src.cast_mut().cast()).map_or(max, |bytes| max.min(bytes / width));
    let mut i = 0;
    while i < limit {
        let addr = src.wrapping_add(i) as usize;
        let left = 0x1000 - (addr & 0xfff);
        let slots = (left / width).max(1).min(limit - i);
        if crate::kernel32::memory::inaccessible(addr, slots * width, false).is_some() {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        for j in i..i + slots {
            if src.wrapping_add(j).read_unaligned() == T::default() {
                return Ok(j);
            }
        }
        i += slots;
    }
    if limit < max {
        return Err(U_ILLEGAL_ARGUMENT_ERROR);
    }
    Ok(limit)
}

pub(super) unsafe fn checked_text_len<T: Copy + Default + PartialEq>(
    src: *const T,
    len: i32,
) -> Result<usize, i32> {
    if len < -1 {
        return Err(U_ILLEGAL_ARGUMENT_ERROR);
    }
    if len == -1 {
        let n = checked_terminated_len(src, i32::MAX as usize + 1)?;
        if n > i32::MAX as usize {
            return Err(U_INDEX_OUTOFBOUNDS_ERROR);
        }
        return Ok(n);
    }
    if !text_span(src, len as usize, false) {
        return Err(U_ILLEGAL_ARGUMENT_ERROR);
    }
    Ok(len as usize)
}

unsafe fn checked_text_input<T: Copy + Default + PartialEq>(
    src: *const T,
    length: i32,
) -> Result<Vec<T>, i32> {
    let n = checked_text_len(src, length)?;
    let mut aligned = Vec::new();
    aligned
        .try_reserve_exact(n)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    for i in 0..n {
        aligned.push(src.wrapping_add(i).read_unaligned());
    }
    Ok(aligned)
}

pub(super) unsafe fn checked_wide_input(src: *const u16, len: i32) -> Result<Vec<u16>, i32> {
    checked_text_input(src, len)
}

fn overlapping_wide(a: *const u16, n: usize, b: *const u16, m: usize) -> bool {
    n != 0
        && m != 0
        && (a as usize) < (b as usize).saturating_add(m * 2)
        && (b as usize) < (a as usize).saturating_add(n * 2)
}

// For ICU operations that leave the caller's buffer unchanged on overflow,
// stage only a small initial result or the existing prefix, then grow to the
// actual required length. Never allocate based only on a guest capacity.
unsafe fn checked_wide_output(
    dest: *mut u16,
    cap: i32,
    initial: &[u16],
    status: *mut i32,
    failure: i32,
    mut transform: impl FnMut(*mut u16, i32, *mut i32) -> i32,
) -> i32 {
    let incoming = read_err(status);
    if status.is_null() || u_failure(incoming) {
        return failure;
    }
    if cap < 0 || initial.len() > cap as usize || !text_span(dest, cap as usize, true) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return failure;
    }
    let mut capacity = cap.min(64.max(initial.len() as i32));
    let mut buffer = Vec::<u16>::new();
    loop {
        buffer.clear();
        if buffer.try_reserve_exact(capacity as usize).is_err() {
            write_err(status, U_MEMORY_ALLOCATION_ERROR);
            return failure;
        }
        buffer.extend_from_slice(initial);
        buffer.resize(capacity as usize, 0);
        let out = if capacity == 0 {
            std::ptr::null_mut()
        } else {
            buffer.as_mut_ptr()
        };
        let mut err = incoming;
        let n = transform(out, capacity, &mut err);
        if capacity < cap
            && n >= capacity
            && n <= cap
            && (err == U_BUFFER_OVERFLOW_ERROR || err == U_STRING_NOT_TERMINATED_WARNING)
        {
            capacity = cap.min(n.saturating_add(1));
            continue;
        }
        if n >= 0 && n <= capacity && !u_failure(err) {
            copy_host_u16_to_guest(dest, cap, &buffer, n);
        }
        write_err(status, err);
        return n;
    }
}

pub unsafe extern "win64" fn u_getFC_NFKC_Closure(
    cp: i32,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    checked_wide_output(dest, capacity, &[], status, 0, |out, cap, err| {
        let Some(closure) = icu_sym!(
            "u_getFC_NFKC_Closure",
            unsafe extern "C" fn(i32, *mut u16, i32, *mut i32) -> i32
        ) else {
            write_err(err, U_UNSUPPORTED_ERROR);
            return 0;
        };
        closure(cp, out, cap, err)
    })
}

pub unsafe extern "win64" fn u_shapeArabic(
    src: *const u16,
    src_len: i32,
    dest: *mut u16,
    capacity: i32,
    options: u32,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return 0;
    }
    if src.is_null() || capacity < 0 || (capacity > 0 && dest.is_null()) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let source = match checked_wide_input(src, src_len) {
        Ok(units) => units,
        Err(err) => {
            write_err(status, err);
            return 0;
        }
    };
    if overlapping_wide(src, source.len(), dest, capacity as usize) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(shape) = icu_sym!(
        "u_shapeArabic",
        unsafe extern "C" fn(*const u16, i32, *mut u16, i32, u32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    checked_wide_output(dest, capacity, &[], status, 0, |out, cap, err| {
        shape(source.as_ptr(), source.len() as i32, out, cap, options, err)
    })
}

// Java identifier rules are category-based, not the Unicode ID_Start and
// ID_Continue binary properties. Category numbers follow Wine's UCharCategory.
pub unsafe extern "win64" fn u_isJavaIDStart(c: i32) -> i8 {
    matches!(u_charType(c), 1..=5 | 22 | 25) as i8 // L, Pc, Sc
}

pub unsafe extern "win64" fn u_isJavaIDPart(c: i32) -> i8 {
    // Add Mn, Mc, Nd, Nl, Cf and the identifier-ignorable controls.
    (matches!(u_charType(c), 1..=6 | 8..=10 | 16 | 22 | 25)
        || matches!(c, 0..=8 | 14..=27 | 0x7f..=0x9f)) as i8
}

pub unsafe extern "win64" fn u_isJavaSpaceChar(c: i32) -> i8 {
    matches!(u_charType(c), 12..=14) as i8 // Zs, Zl, Zp
}

pub unsafe extern "win64" fn u_getBidiPairedBracket(c: i32) -> i32 {
    const UCHAR_BIDI_PAIRED_BRACKET_TYPE: i32 = 0x1015;
    if u_getIntPropertyValue(c, UCHAR_BIDI_PAIRED_BRACKET_TYPE) != 0 {
        u_charMirror(c)
    } else {
        c
    }
}

pub unsafe extern "win64" fn ublock_getCode(c: i32) -> i32 {
    const UCHAR_BLOCK: i32 = 0x1001;
    u_getIntPropertyValue(c, UCHAR_BLOCK)
}

pub unsafe extern "win64" fn u_enumCharTypes(callback: usize, context: *const c_void) {
    if !valid_callback(callback) {
        return;
    }
    // Each callback receives one maximal half-open range. Stop immediately
    // when its UBool result is false, including for the initial C0 range.
    let mut first = 0;
    let mut category = u_charType(0);
    for next in 1..=0x110000 {
        let value = if next < 0x110000 {
            u_charType(next)
        } else {
            -1
        };
        if value != category {
            if !valid_callback(callback) {
                return;
            }
            let more = crate::call_guest8(
                callback,
                context as u64,
                first as u64,
                next as u64,
                category as u64,
                0,
                0,
                0,
                0,
            ) as i8;
            if more == 0 {
                break;
            }
            first = next;
            category = value;
        }
    }
}

pub unsafe extern "win64" fn u_stringHasBinaryProperty(
    s: *const u16,
    length: i32,
    which: i32,
) -> i8 {
    if s.is_null() || length == 0 || which < 0 {
        return 0;
    }
    let Ok(limit) = checked_text_len(s, length.max(-1)) else {
        return 0;
    };
    if limit == 0 {
        return 0;
    }
    let (first, width) = utf16_point(s, 0, limit);
    if width == limit {
        return u_hasBinaryProperty(first, which);
    }
    // UTS #51 introduced the string-valued emoji properties after the
    // Extended_Pictographic selector. Older properties have no string values.
    if which <= 64 {
        return 0;
    }
    let Some(query) = icu_sym!(
        "u_stringHasBinaryProperty",
        unsafe extern "C" fn(*const u16, i32, i32) -> i8
    ) else {
        return 0; // No data for the requested string property.
    };
    let Ok(units) = checked_wide_input(s, length.max(-1)) else {
        return 0;
    };
    query(units.as_ptr(), units.len() as i32, which)
}

pub unsafe extern "win64" fn u_charFromName(
    name_choice: i32,
    name: *const c_char,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0xffff;
    }
    if name_choice >= 4 || !matches!(checked_text_len(name, -1), Ok(n) if n > 0) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0xffff;
    }
    let Some(lookup) = icu_sym!(
        "u_charFromName",
        unsafe extern "C" fn(i32, *const c_char, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0xffff;
    };
    // Invariant bytes have alignment one and must not be re-encoded as ANSI.
    let code = lookup(name_choice, name, &mut err);
    write_err(status, err);
    code
}

#[derive(Clone, Copy)]
struct NameEnumeration {
    callback: usize,
    context: *mut c_void,
}

unsafe extern "C" fn visit_icu_name(
    data: *mut c_void,
    code: i32,
    choice: i32,
    name: *const c_char,
    length: i32,
) -> i8 {
    let guest = data.cast::<NameEnumeration>().read_unaligned();
    if !valid_callback(guest.callback) {
        return 0;
    }
    crate::call_guest8(
        guest.callback,
        guest.context as u64,
        code as u64,
        choice as u64,
        name as u64,
        length as u64,
        0,
        0,
        0,
    ) as i8
}

pub unsafe extern "win64" fn u_enumCharNames(
    start: i32,
    limit: i32,
    callback: usize,
    context: *mut c_void,
    name_choice: i32,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return;
    }
    if !valid_callback(callback) || !(0..4).contains(&name_choice) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return;
    }
    type Visitor = unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char, i32) -> i8;
    let Some(enumerate) = icu_sym!(
        "u_enumCharNames",
        unsafe extern "C" fn(i32, i32, Visitor, *mut c_void, i32, *mut i32)
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    };
    // The host calls the adapter synchronously. The guest address is never
    // handed to ICU as native code, and the adapter keeps no global state.
    let mut visitor = NameEnumeration { callback, context };
    enumerate(
        start,
        limit,
        visit_icu_name,
        std::ptr::addr_of_mut!(visitor).cast(),
        name_choice,
        &mut err,
    );
    write_err(status, err);
}

pub unsafe extern "win64" fn u_charName(
    code: i32,
    name_choice: i32,
    buffer: *mut c_char,
    buffer_len: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    if buffer_len < 0 || !text_span(buffer, buffer_len as usize, true) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(f) = icu_sym!(
        "u_charName",
        unsafe extern "C" fn(i32, i32, *mut c_char, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    // The output is byte-aligned. Avoid allocating the guest's entire
    // declared capacity for a character name or overwriting on failed input.
    let n = f(code, name_choice, buffer, buffer_len, &mut err);
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn u_getDataVersion(version: *mut u8, status: *mut i32) {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return;
    }
    if !text_span(version, 4, true) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return;
    }
    let Some(query) = icu_sym!("u_getDataVersion", unsafe extern "C" fn(*mut u8, *mut i32)) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    };
    let mut fields = [0; 4];
    query(fields.as_mut_ptr(), &mut err);
    if !u_failure(err) {
        version.cast::<[u8; 4]>().write_unaligned(fields);
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn u_charAge(c: i32, version_array: *mut u8) {
    if version_array.is_null() {
        return;
    }
    let mut v = [0u8; 4];
    if let Some(f) = icu_sym!("u_charAge", unsafe extern "C" fn(i32, *mut u8)) {
        f(c, v.as_mut_ptr());
    }
    std::ptr::copy_nonoverlapping(v.as_ptr(), version_array, 4);
}

pub unsafe extern "win64" fn u_errorName(code: i32) -> *const c_char {
    if let Some(f) = icu_sym!("u_errorName", unsafe extern "C" fn(i32) -> *const c_char) {
        return f(code);
    }
    let s: &'static [u8] = match code {
        U_ZERO_ERROR => b"U_ZERO_ERROR\0",
        U_ILLEGAL_ARGUMENT_ERROR => b"U_ILLEGAL_ARGUMENT_ERROR\0",
        U_MISSING_RESOURCE_ERROR => b"U_MISSING_RESOURCE_ERROR\0",
        U_INVALID_FORMAT_ERROR => b"U_INVALID_FORMAT_ERROR\0",
        U_FILE_ACCESS_ERROR => b"U_FILE_ACCESS_ERROR\0",
        U_INTERNAL_PROGRAM_ERROR => b"U_INTERNAL_PROGRAM_ERROR\0",
        U_MEMORY_ALLOCATION_ERROR => b"U_MEMORY_ALLOCATION_ERROR\0",
        U_INDEX_OUTOFBOUNDS_ERROR => b"U_INDEX_OUTOFBOUNDS_ERROR\0",
        U_PARSE_ERROR => b"U_PARSE_ERROR\0",
        U_INVALID_CHAR_FOUND => b"U_INVALID_CHAR_FOUND\0",
        U_BUFFER_OVERFLOW_ERROR => b"U_BUFFER_OVERFLOW_ERROR\0",
        U_UNSUPPORTED_ERROR => b"U_UNSUPPORTED_ERROR\0",
        U_INVALID_STATE_ERROR => b"U_INVALID_STATE_ERROR\0",
        U_STRING_NOT_TERMINATED_WARNING => b"U_STRING_NOT_TERMINATED_WARNING\0",
        _ => b"[BOGUS UErrorCode]\0",
    };
    s.as_ptr() as *const c_char
}

// Opaque UnicodeSet handles. Keep code-point ranges as a sorted alternating
// list of starts and exclusive limits. Unlike the serialized format below,
// this internal list includes a final 0x110000 limit. Strings are separate
// elements ordered by UTF-16 code units, including the empty string.
#[derive(Clone, Default, PartialEq, Eq)]
struct SetElements {
    bounds: Vec<i32>,
    strings: std::collections::BTreeSet<Vec<u16>>,
}

#[derive(Clone, Copy)]
enum SetOp {
    Union,
    Difference,
    Intersection,
    ExclusiveOr,
}

impl SetOp {
    fn combine(self, a: bool, b: bool) -> bool {
        match self {
            Self::Union => a || b,
            Self::Difference => a && !b,
            Self::Intersection => a && b,
            Self::ExclusiveOr => a != b,
        }
    }
}

impl SetElements {
    fn range(start: i32, end: i32) -> Self {
        let mut set = Self::default();
        let (start, end) = (start.clamp(0, 0x10ffff), end.clamp(0, 0x10ffff));
        if start <= end {
            set.bounds.extend([start, end + 1]);
        }
        set
    }

    fn contains(&self, cp: i32) -> bool {
        self.bounds.partition_point(|&b| b <= cp) % 2 != 0
    }

    fn contains_range(&self, start: i32, end: i32) -> bool {
        let i = self.bounds.partition_point(|&b| b <= start);
        i % 2 != 0 && end < self.bounds[i]
    }

    fn count_points(&self) -> i32 {
        self.bounds.chunks_exact(2).map(|r| r[1] - r[0]).sum()
    }

    fn combine_bounds(&mut self, other: &[i32], op: SetOp) {
        // Sweep both lists at once. Toggling equal endpoints together
        // coalesces touching runs and removes zero-width gaps.
        let mut bounds = Vec::with_capacity(self.bounds.len() + other.len());
        let (mut a, mut b) = (0, 0);
        while a < self.bounds.len() || b < other.len() {
            let x = self.bounds.get(a).copied().unwrap_or(i32::MAX);
            let y = other.get(b).copied().unwrap_or(i32::MAX);
            a += usize::from(x <= y);
            b += usize::from(y <= x);
            if op.combine(a & 1 != 0, b & 1 != 0) != (bounds.len() & 1 != 0) {
                bounds.push(x.min(y));
            }
        }
        self.bounds = bounds;
    }

    fn combine(&mut self, other: &Self, op: SetOp) {
        self.combine_bounds(&other.bounds, op);
        match op {
            SetOp::Union => self.strings.extend(other.strings.iter().cloned()),
            SetOp::Difference => self.strings.retain(|s| !other.strings.contains(s)),
            SetOp::Intersection => self.strings.retain(|s| other.strings.contains(s)),
            SetOp::ExclusiveOr => {
                self.strings = self
                    .strings
                    .symmetric_difference(&other.strings)
                    .cloned()
                    .collect();
            }
        }
    }

    fn contains_all(&self, other: &Self) -> bool {
        other.strings.is_subset(&self.strings)
            && other
                .bounds
                .chunks_exact(2)
                .all(|r| self.contains_range(r[0], r[1] - 1))
    }

    fn intersects(&self, other: &Self) -> bool {
        !self.strings.is_disjoint(&other.strings)
            || other.bounds.chunks_exact(2).any(|r| {
                let i = self.bounds.partition_point(|&b| b <= r[0]);
                i & 1 != 0 || self.bounds.get(i).is_some_and(|&b| b < r[1])
            })
    }

    fn from_points(text: &[u16]) -> Self {
        let mut points = Vec::new();
        let mut i = 0;
        while i < text.len() {
            let (cp, width) = unsafe { utf16_point(text.as_ptr(), i, text.len()) };
            points.push(cp);
            i += width;
        }
        points.sort_unstable();
        points.dedup();
        let mut set = Self::default();
        for cp in points {
            if set.bounds.last() == Some(&cp) {
                set.bounds.pop();
            } else {
                set.bounds.push(cp);
            }
            set.bounds.push(cp + 1);
        }
        set
    }
}

fn single_set_point(units: &[u16]) -> Option<i32> {
    match units {
        [unit] => Some(*unit as i32),
        [lead, trail] if is_lead(*lead) && is_trail(*trail) => Some(join_surrogates(*lead, *trail)),
        _ => None,
    }
}

struct UnicodeSetEntry {
    // A guest receives an opaque identity, never a pointer to Rust vectors.
    _identity: Box<u8>,
    elements: SetElements,
    frozen: bool,
    borrowed: bool,
    property: Option<i32>,
    pattern: Option<(Vec<u16>, u32)>,
}

fn unicode_sets() -> &'static Mutex<HashMap<usize, UnicodeSetEntry>> {
    static SETS: OnceLock<Mutex<HashMap<usize, UnicodeSetEntry>>> = OnceLock::new();
    SETS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_unicode_set(elements: SetElements, frozen: bool, property: Option<i32>) -> *mut c_void {
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    if property.is_some() {
        if let Some((&key, _)) = sets.iter().find(|(_, entry)| entry.property == property) {
            return key as *mut c_void;
        }
    }
    let mut identity = Box::new(0u8);
    let key = std::ptr::addr_of_mut!(*identity) as usize;
    sets.insert(
        key,
        UnicodeSetEntry {
            _identity: identity,
            elements,
            frozen,
            borrowed: false,
            property,
            pattern: None,
        },
    );
    key as *mut c_void
}

fn read_set<T>(set: *const c_void, fallback: T, read: impl FnOnce(&SetElements) -> T) -> T {
    let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    sets.get(&(set as usize))
        .map_or(fallback, |entry| read(&entry.elements))
}

fn change_set(set: *mut c_void, change: impl FnOnce(&mut SetElements)) {
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = sets.get_mut(&(set as usize)).filter(|s| !s.frozen) {
        change(&mut entry.elements);
        entry.pattern = None;
    }
}

pub unsafe extern "win64" fn uset_open(start: i32, end: i32) -> *mut c_void {
    register_unicode_set(SetElements::range(start, end), false, None)
}

pub unsafe extern "win64" fn uset_openEmpty() -> *mut c_void {
    register_unicode_set(SetElements::default(), false, None)
}

pub unsafe extern "win64" fn uset_close(set: *mut c_void) {
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let key = set as usize;
    if sets.get(&key).is_some_and(|entry| !entry.borrowed && entry.property.is_none()) {
        sets.remove(&key);
    }
}

fn clone_unicode_set(set: *const c_void, thaw: bool) -> *mut c_void {
    let snapshot = {
        let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        sets.get(&(set as usize)).map(|entry| {
            (
                entry.elements.clone(),
                entry.frozen && !thaw,
                entry.pattern.clone(),
            )
        })
    };
    snapshot.map_or(std::ptr::null_mut(), |(elements, frozen, pattern)| {
        let copy = register_unicode_set(elements, frozen, None);
        let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = sets.get_mut(&(copy as usize)) {
            entry.pattern = pattern;
        }
        copy
    })
}

pub unsafe extern "win64" fn uset_clone(set: *const c_void) -> *mut c_void {
    clone_unicode_set(set, false)
}

pub unsafe extern "win64" fn uset_cloneAsThawed(set: *const c_void) -> *mut c_void {
    clone_unicode_set(set, true)
}

pub unsafe extern "win64" fn uset_isFrozen(set: *const c_void) -> i8 {
    let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    sets.get(&(set as usize)).is_some_and(|entry| entry.frozen) as i8
}

pub unsafe extern "win64" fn uset_freeze(set: *mut c_void) {
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = sets.get_mut(&(set as usize)) {
        entry.frozen = true;
    }
}

pub unsafe extern "win64" fn uset_clear(set: *mut c_void) {
    change_set(set, |s| *s = SetElements::default());
}

pub unsafe extern "win64" fn uset_compact(set: *mut c_void) {
    change_set(set, |s| s.bounds.shrink_to_fit());
}

pub unsafe extern "win64" fn uset_removeAllStrings(set: *mut c_void) {
    change_set(set, |s| s.strings.clear());
}

pub unsafe extern "win64" fn uset_set(set: *mut c_void, start: i32, end: i32) {
    change_set(set, |s| *s = SetElements::range(start, end));
}

fn change_set_range(set: *mut c_void, start: i32, end: i32, op: SetOp) {
    let range = SetElements::range(start, end);
    change_set(set, |s| {
        if range.bounds.is_empty() && matches!(op, SetOp::Intersection) {
            *s = SetElements::default();
        } else {
            s.combine_bounds(&range.bounds, op);
        }
    });
}

pub unsafe extern "win64" fn uset_add(set: *mut c_void, c: i32) {
    change_set_range(set, c, c, SetOp::Union);
}

pub unsafe extern "win64" fn uset_addRange(set: *mut c_void, start: i32, end: i32) {
    change_set_range(set, start, end, SetOp::Union);
}

pub unsafe extern "win64" fn uset_remove(set: *mut c_void, c: i32) {
    change_set_range(set, c, c, SetOp::Difference);
}

pub unsafe extern "win64" fn uset_removeRange(set: *mut c_void, start: i32, end: i32) {
    change_set_range(set, start, end, SetOp::Difference);
}

pub unsafe extern "win64" fn uset_retain(set: *mut c_void, start: i32, end: i32) {
    change_set_range(set, start, end, SetOp::Intersection);
}

pub unsafe extern "win64" fn uset_complement(set: *mut c_void) {
    change_set_range(set, 0, 0x10ffff, SetOp::ExclusiveOr);
}

pub unsafe extern "win64" fn uset_complementRange(set: *mut c_void, start: i32, end: i32) {
    change_set_range(set, start, end, SetOp::ExclusiveOr);
}

unsafe fn change_set_text(
    set: *mut c_void,
    text: *const u16,
    length: i32,
    individual: bool,
    op: SetOp,
) {
    let Ok(units) = checked_wide_input(text, length) else {
        return;
    };
    let mut other = SetElements::default();
    if individual {
        other = SetElements::from_points(&units);
    } else if let Some(cp) = single_set_point(&units) {
        change_set_range(set, cp, cp, op);
        return;
    } else {
        other.strings.insert(units);
    }
    change_set(set, |s| s.combine(&other, op));
}

pub unsafe extern "win64" fn uset_addString(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, false, SetOp::Union);
}

pub unsafe extern "win64" fn uset_removeString(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, false, SetOp::Difference);
}

pub unsafe extern "win64" fn uset_retainString(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, false, SetOp::Intersection);
}

pub unsafe extern "win64" fn uset_complementString(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, false, SetOp::ExclusiveOr);
}

pub unsafe extern "win64" fn uset_addAllCodePoints(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, true, SetOp::Union);
}

pub unsafe extern "win64" fn uset_removeAllCodePoints(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, true, SetOp::Difference);
}

pub unsafe extern "win64" fn uset_retainAllCodePoints(set: *mut c_void, s: *const u16, len: i32) {
    change_set_text(set, s, len, true, SetOp::Intersection);
}

pub unsafe extern "win64" fn uset_complementAllCodePoints(
    set: *mut c_void,
    s: *const u16,
    len: i32,
) {
    change_set_text(set, s, len, true, SetOp::ExclusiveOr);
}

fn change_sets(set: *mut c_void, other: *const c_void, op: SetOp) {
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    if std::ptr::eq(set, other) {
        if matches!(op, SetOp::Difference | SetOp::ExclusiveOr) {
            if let Some(entry) = sets.get_mut(&(set as usize)).filter(|s| !s.frozen) {
                entry.elements = SetElements::default();
                entry.pattern = None;
            }
        }
        return;
    }
    let [Some(a), Some(b)] = sets.get_disjoint_mut([&(set as usize), &(other as usize)]) else {
        return;
    };
    if !a.frozen {
        a.elements.combine(&b.elements, op);
        a.pattern = None;
    }
}

pub unsafe extern "win64" fn uset_addAll(set: *mut c_void, other: *const c_void) {
    change_sets(set, other, SetOp::Union);
}

pub unsafe extern "win64" fn uset_removeAll(set: *mut c_void, other: *const c_void) {
    change_sets(set, other, SetOp::Difference);
}

pub unsafe extern "win64" fn uset_retainAll(set: *mut c_void, other: *const c_void) {
    change_sets(set, other, SetOp::Intersection);
}

pub unsafe extern "win64" fn uset_complementAll(set: *mut c_void, other: *const c_void) {
    change_sets(set, other, SetOp::ExclusiveOr);
}

pub unsafe extern "win64" fn uset_contains(set: *const c_void, cp: i32) -> i8 {
    read_set(set, false, |s| s.contains(cp)) as i8
}

pub unsafe extern "win64" fn uset_containsRange(set: *const c_void, start: i32, end: i32) -> i8 {
    read_set(set, false, |s| s.contains_range(start, end)) as i8
}

pub unsafe extern "win64" fn uset_containsString(
    set: *const c_void,
    text: *const u16,
    length: i32,
) -> i8 {
    let Ok(units) = checked_wide_input(text, length) else {
        return 0;
    };
    read_set(set, false, |s| {
        single_set_point(&units).map_or_else(|| s.strings.contains(&units), |cp| s.contains(cp))
    }) as i8
}

// USET_SPAN_CONTAINED may need to revisit a shorter match to reach a
// longer span. USET_SPAN_SIMPLE always takes the longest next match. Keep
// positions in the original encoding so UTF-8 answers count bytes.
fn span_set<T: Eq>(
    set: &SetElements,
    text: &[T],
    strings: &[&[T]],
    condition: i32,
    backwards: bool,
    point: impl Fn(usize) -> (i32, usize),
    boundary: impl Fn(usize) -> bool,
) -> usize {
    let n = text.len();
    let mut pending = std::collections::BTreeSet::new();
    let mut i = 0;
    let branch = condition == 1 && !strings.is_empty();
    while i < n {
        let pos = if backwards { n - i } else { i };
        let (cp, width) = point(pos);
        let mut best = if set.contains(cp) { width } else { 0 };
        for token in strings {
            let size = token.len();
            if size == 0 || size > n - i {
                continue;
            }
            let (start, limit) = if backwards {
                (pos - size, pos)
            } else {
                (pos, pos + size)
            };
            if text[start..limit] == **token && boundary(if backwards { start } else { limit }) {
                if branch && best != 0 {
                    pending.insert(i + best);
                }
                best = best.max(size);
                if branch && size < best {
                    pending.insert(i + size);
                }
            }
        }
        if condition == 0 {
            if best != 0 {
                break;
            }
            i += width;
        } else if branch {
            if best != 0 {
                pending.insert(i + best);
            }
            let Some(next) = pending.pop_first() else {
                break;
            };
            i = next;
        } else if best != 0 {
            i += best;
        } else {
            break;
        }
    }
    if backwards {
        n - i
    } else {
        i
    }
}

fn span_set_wide(set: &SetElements, units: &[u16], condition: i32, backwards: bool) -> usize {
    let strings: Vec<_> = set.strings.iter().map(Vec::as_slice).collect();
    span_set(
        set,
        units,
        &strings,
        condition,
        backwards,
        |pos| unsafe {
            if backwards {
                let (cp, begin) = previous_utf16_point(units.as_ptr(), pos);
                (cp, pos - begin)
            } else {
                utf16_point(units.as_ptr(), pos, units.len())
            }
        },
        |i| i == 0 || i == units.len() || !is_lead(units[i - 1]) || !is_trail(units[i]),
    )
}

pub unsafe extern "win64" fn uset_containsAllCodePoints(
    set: *const c_void,
    text: *const u16,
    length: i32,
) -> i8 {
    let Ok(units) = checked_wide_input(text, length) else {
        return 0;
    };
    read_set(set, false, |s| {
        span_set_wide(s, &units, 1, false) == units.len()
    }) as i8
}

pub unsafe extern "win64" fn uset_span(
    set: *const c_void,
    text: *const u16,
    length: i32,
    condition: i32,
) -> i32 {
    let Ok(units) = checked_wide_input(text, length) else {
        return 0;
    };
    read_set(set, 0, |s| {
        span_set_wide(s, &units, condition, false) as i32
    })
}

pub unsafe extern "win64" fn uset_spanBack(
    set: *const c_void,
    text: *const u16,
    length: i32,
    condition: i32,
) -> i32 {
    let Ok(units) = checked_wide_input(text, length) else {
        return 0;
    };
    read_set(set, 0, |s| span_set_wide(s, &units, condition, true) as i32)
}

unsafe fn span_set_utf8(
    set: *const c_void,
    text: *const c_char,
    length: i32,
    condition: i32,
    backwards: bool,
) -> i32 {
    if text.is_null() || length < -1 {
        return 0;
    }
    let Ok(bytes) = checked_text_input(text.cast::<u8>(), length) else {
        return 0;
    };
    let n = bytes.len() as i32;
    read_set(set, 0, |s| {
        let valid: Vec<_> = s
            .strings
            .iter()
            .filter_map(|u| String::from_utf16(u).ok())
            .collect();
        let strings: Vec<_> = valid.iter().map(String::as_bytes).collect();
        span_set(
            s,
            &bytes,
            &strings,
            condition,
            backwards,
            |pos| {
                if backwards {
                    let (cp, start) = iter_utf8_prev(bytes.as_ptr(), pos as i32);
                    (cp, pos - start as usize)
                } else {
                    let (cp, end) = iter_utf8_next(bytes.as_ptr(), pos as i32, n);
                    (cp, end as usize - pos)
                }
            },
            |_| true,
        ) as i32
    })
}

pub unsafe extern "win64" fn uset_spanUTF8(
    set: *const c_void,
    text: *const c_char,
    length: i32,
    condition: i32,
) -> i32 {
    span_set_utf8(set, text, length, condition, false)
}

pub unsafe extern "win64" fn uset_spanBackUTF8(
    set: *const c_void,
    text: *const c_char,
    length: i32,
    condition: i32,
) -> i32 {
    span_set_utf8(set, text, length, condition, true)
}

fn compare_sets(
    a: *const c_void,
    b: *const c_void,
    test: impl FnOnce(&SetElements, &SetElements) -> bool,
) -> i8 {
    let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let (Some(a), Some(b)) = (sets.get(&(a as usize)), sets.get(&(b as usize))) else {
        return 0;
    };
    test(&a.elements, &b.elements) as i8
}

pub unsafe extern "win64" fn uset_equals(a: *const c_void, b: *const c_void) -> i8 {
    compare_sets(a, b, |a, b| a == b)
}

pub unsafe extern "win64" fn uset_containsAll(a: *const c_void, b: *const c_void) -> i8 {
    compare_sets(a, b, SetElements::contains_all)
}

pub unsafe extern "win64" fn uset_containsSome(a: *const c_void, b: *const c_void) -> i8 {
    compare_sets(a, b, SetElements::intersects)
}

pub unsafe extern "win64" fn uset_containsNone(a: *const c_void, b: *const c_void) -> i8 {
    compare_sets(a, b, |a, b| !a.intersects(b))
}

pub unsafe extern "win64" fn uset_hasStrings(set: *const c_void) -> i8 {
    read_set(set, false, |s| !s.strings.is_empty()) as i8
}

pub unsafe extern "win64" fn uset_isEmpty(set: *const c_void) -> i8 {
    read_set(set, false, |s| s.strings.is_empty() && s.bounds.is_empty()) as i8
}

pub unsafe extern "win64" fn uset_size(set: *const c_void) -> i32 {
    read_set(set, 0, |s| {
        s.count_points().saturating_add(s.strings.len() as i32)
    })
}

pub unsafe extern "win64" fn uset_getRangeCount(set: *const c_void) -> i32 {
    read_set(set, 0, |s| (s.bounds.len() / 2) as i32)
}

pub unsafe extern "win64" fn uset_getItemCount(set: *const c_void) -> i32 {
    read_set(set, 0, |s| (s.bounds.len() / 2 + s.strings.len()) as i32)
}

pub unsafe extern "win64" fn uset_indexOf(set: *const c_void, cp: i32) -> i32 {
    read_set(set, -1, |s| {
        let mut before = 0;
        for pair in s.bounds.chunks_exact(2) {
            if cp < pair[0] {
                break;
            }
            if cp < pair[1] {
                return before + cp - pair[0];
            }
            before += pair[1] - pair[0];
        }
        -1
    })
}

pub unsafe extern "win64" fn uset_charAt(set: *const c_void, mut index: i32) -> i32 {
    if index < 0 {
        return -1;
    }
    read_set(set, -1, |s| {
        for pair in s.bounds.chunks_exact(2) {
            let width = pair[1] - pair[0];
            if index < width {
                return pair[0] + index;
            }
            index -= width;
        }
        -1
    })
}

pub unsafe extern "win64" fn uset_getItem(
    set: *const c_void,
    index: i32,
    start: *mut i32,
    end: *mut i32,
    string: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = sets.get(&(set as usize)).filter(|_| index >= 0) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return -1;
    };
    let s = &entry.elements;
    let index = index as usize;
    let ranges = s.bounds.len() / 2;
    if index < ranges {
        if !text_span(start, 1, true) || !text_span(end, 1, true) {
            write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
            return -1;
        }
        start.write_unaligned(s.bounds[index * 2]);
        end.write_unaligned(s.bounds[index * 2 + 1] - 1);
        return 0;
    }
    let Some(units) = s.strings.iter().nth(index - ranges) else {
        write_err(status, U_INDEX_OUTOFBOUNDS_ERROR);
        return -1;
    };
    let n = units.len() as i32;
    if cap < 0 || !text_span(string, cap as usize, true) {
        err = U_ILLEGAL_ARGUMENT_ERROR;
    } else if n > cap {
        err = U_BUFFER_OVERFLOW_ERROR;
    } else {
        for (i, &unit) in units.iter().enumerate() {
            string.add(i).write_unaligned(unit);
        }
        if n == cap {
            err = U_STRING_NOT_TERMINATED_WARNING;
        } else {
            string.add(units.len()).write_unaligned(0);
            if err == U_STRING_NOT_TERMINATED_WARNING {
                err = U_ZERO_ERROR;
            }
        }
    }
    write_err(status, err);
    n
}

pub unsafe extern "win64" fn uset_serialize(
    set: *const c_void,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return 0;
    }
    let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = sets.get(&(set as usize)) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    };
    if capacity < 0 || !text_span(dest, capacity as usize, true) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    // Only code points are serialized. A final end-of-Unicode sentinel is
    // implicit. Supplementary boundaries use high/low words, not surrogates.
    let bounds = &entry.elements.bounds;
    let bounds = bounds.strip_suffix(&[0x110000]).unwrap_or(bounds);
    let bmp = bounds.partition_point(|&b| b < 0x10000);
    let length = bmp + (bounds.len() - bmp) * 2;
    if length > 0x7fff {
        write_err(status, U_INDEX_OUTOFBOUNDS_ERROR);
        return 0;
    }
    let extended = bmp < length;
    let needed = length as i32 + if extended { 2 } else { 1 };
    if capacity < needed {
        write_err(status, U_BUFFER_OVERFLOW_ERROR);
        return needed;
    }
    dest.write_unaligned(length as u16 | if extended { 0x8000 } else { 0 });
    let mut i = 1;
    if extended {
        dest.add(i).write_unaligned(bmp as u16);
        i += 1;
    }
    for &boundary in bounds {
        if boundary > 0xffff {
            dest.add(i).write_unaligned((boundary >> 16) as u16);
            i += 1;
        }
        dest.add(i).write_unaligned(boundary as u16);
        i += 1;
    }
    needed
}

// Patterns, Unicode property data and case closure use the installed ICU
// data engine. Native sets are temporary. Snapshot ranges and strings into
// the same Rust representation as explicitly constructed guest sets.
type CloseUnicodeSet = unsafe extern "C" fn(*mut c_void);

struct TemporaryUnicodeSet {
    raw: *mut c_void,
    close: CloseUnicodeSet,
}

impl Drop for TemporaryUnicodeSet {
    fn drop(&mut self) {
        unsafe { (self.close)(self.raw) }
    }
}

impl TemporaryUnicodeSet {
    unsafe fn empty() -> Result<Self, i32> {
        let close = icu_sym!("uset_close", CloseUnicodeSet).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = icu_sym!("uset_openEmpty", unsafe extern "C" fn() -> *mut c_void)
            .ok_or(U_UNSUPPORTED_ERROR)?;
        let raw = open();
        if raw.is_null() {
            return Err(U_MEMORY_ALLOCATION_ERROR);
        }
        Ok(Self { raw, close })
    }

    unsafe fn parse(text: &[u16], options: u32, err: &mut i32) -> Result<Self, i32> {
        let close = icu_sym!("uset_close", CloseUnicodeSet).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = icu_sym!(
            "uset_openPatternOptions",
            unsafe extern "C" fn(*const u16, i32, u32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let raw = open(text.as_ptr(), text.len() as i32, options, err);
        if raw.is_null() {
            return Err(if u_failure(*err) {
                *err
            } else {
                U_MEMORY_ALLOCATION_ERROR
            });
        }
        let owned = Self { raw, close };
        if u_failure(*err) {
            return Err(*err);
        }
        Ok(owned)
    }

    unsafe fn from_elements(elements: &SetElements) -> Result<Self, i32> {
        let add_range = icu_sym!("uset_addRange", unsafe extern "C" fn(*mut c_void, i32, i32))
            .ok_or(U_UNSUPPORTED_ERROR)?;
        let add_string = icu_sym!(
            "uset_addString",
            unsafe extern "C" fn(*mut c_void, *const u16, i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let host = Self::empty()?;
        for r in elements.bounds.chunks_exact(2) {
            add_range(host.raw, r[0], r[1] - 1);
        }
        for units in &elements.strings {
            add_string(host.raw, units.as_ptr(), units.len() as i32);
        }
        Ok(host)
    }
}

unsafe fn snapshot_unicode_set(raw: *const c_void) -> Result<SetElements, i32> {
    type Count = unsafe extern "C" fn(*const c_void) -> i32;
    let ranges = icu_sym!("uset_getRangeCount", Count).ok_or(U_UNSUPPORTED_ERROR)?(raw);
    let items = icu_sym!("uset_getItemCount", Count).ok_or(U_UNSUPPORTED_ERROR)?(raw);
    let item = icu_sym!(
        "uset_getItem",
        unsafe extern "C" fn(
            *const c_void,
            i32,
            *mut i32,
            *mut i32,
            *mut u16,
            i32,
            *mut i32,
        ) -> i32
    )
    .ok_or(U_UNSUPPORTED_ERROR)?;
    if !(0..=0x88000).contains(&ranges) || ranges > items {
        return Err(U_INTERNAL_PROGRAM_ERROR);
    }
    let mut out = SetElements::default();
    out.bounds
        .try_reserve_exact(ranges as usize * 2)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    for i in 0..items {
        let (mut lo, mut hi, mut err) = (0, 0, 0);
        let len = item(raw, i, &mut lo, &mut hi, std::ptr::null_mut(), 0, &mut err);
        if i < ranges {
            if u_failure(err) {
                return Err(err);
            }
            if len != 0 || lo < 0 || hi < lo || hi > 0x10ffff {
                return Err(U_INTERNAL_PROGRAM_ERROR);
            }
            out.bounds.extend([lo, hi + 1]);
            continue;
        }
        if u_failure(err) && err != U_BUFFER_OVERFLOW_ERROR {
            return Err(err);
        }
        let cap = len
            .checked_add(1)
            .filter(|&n| n > 0)
            .ok_or(U_INDEX_OUTOFBOUNDS_ERROR)?;
        let mut units = Vec::new();
        units
            .try_reserve_exact(cap as usize)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        units.resize(cap as usize, 0u16);
        err = 0;
        let written = item(raw, i, &mut lo, &mut hi, units.as_mut_ptr(), cap, &mut err);
        if u_failure(err) {
            return Err(err);
        }
        if written != len {
            return Err(U_INTERNAL_PROGRAM_ERROR);
        }
        units.truncate(len as usize);
        out.strings.insert(units);
    }
    Ok(out)
}

pub unsafe extern "win64" fn u_getBinaryPropertySet(which: i32, status: *mut i32) -> *const c_void {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return std::ptr::null();
    }
    if !(0..0x1000).contains(&which) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null();
    }
    {
        let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((&key, _)) = sets.iter().find(|(_, entry)| entry.property == Some(which)) {
            return key as *const c_void;
        }
    }
    let Some(property) = icu_sym!(
        "u_getBinaryPropertySet",
        unsafe extern "C" fn(i32, *mut i32) -> *const c_void
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null();
    };
    let raw = property(which, &mut err);
    if raw.is_null() || u_failure(err) {
        write_err(
            status,
            if u_failure(err) {
                err
            } else {
                U_MISSING_RESOURCE_ERROR
            },
        );
        return std::ptr::null();
    }
    // Property sets belong to ICU. Do not close this borrowed handle.
    match snapshot_unicode_set(raw) {
        Ok(elements) => {
            write_err(status, err);
            register_unicode_set(elements, true, Some(which))
        }
        Err(code) => {
            write_err(status, code);
            std::ptr::null()
        }
    }
}

pub unsafe extern "win64" fn uset_resemblesPattern(text: *const u16, length: i32, pos: i32) -> i8 {
    if text.is_null() || pos < 0 || length < -1 {
        return 0;
    }
    // Recognizing a prefix needs at most five units from the given offset.
    let pos = pos as usize;
    let len = if length < 0 {
        checked_terminated_len(text, pos + 5)
    } else {
        checked_text_len(text, length)
    };
    let Ok(n) = len else { return 0 };
    if pos + 2 > n {
        return 0;
    }
    match text.add(pos).read_unaligned() {
        0x5b => 1, // '['
        0x5c if pos + 5 <= n => {
            matches!(text.add(pos + 1).read_unaligned(), 0x70 | 0x50 | 0x4e) as i8
        }
        _ => 0,
    }
}

pub unsafe extern "win64" fn uset_openPatternOptions(
    pattern: *const u16,
    length: i32,
    options: u32,
    status: *mut i32,
) -> *mut c_void {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return std::ptr::null_mut();
    }
    let result = (|| {
        let units = checked_wide_input(pattern, length)?;
        let host = TemporaryUnicodeSet::parse(&units, options, &mut err)?;
        let elements = snapshot_unicode_set(host.raw)?;
        Ok((elements, units))
    })();
    match result {
        Ok((elements, units)) => {
            let set = register_unicode_set(elements, false, None);
            let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = sets.get_mut(&(set as usize)) {
                entry.pattern = Some((units, options));
            }
            write_err(status, err);
            set
        }
        Err(code) => {
            write_err(status, code);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn uset_openPattern(
    pattern: *const u16,
    length: i32,
    status: *mut i32,
) -> *mut c_void {
    uset_openPatternOptions(pattern, length, 0, status)
}

pub unsafe extern "win64" fn uset_applyPattern(
    set: *mut c_void,
    pattern: *const u16,
    length: i32,
    options: u32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = sets.get_mut(&(set as usize)) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    };
    if entry.frozen {
        write_err(status, U_NO_WRITE_PERMISSION);
        return 0;
    }
    let result = (|| {
        let apply = icu_sym!(
            "uset_applyPattern",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, u32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let mut units = checked_wide_input(pattern, length)?;
        let host = TemporaryUnicodeSet::empty()?;
        let consumed = apply(
            host.raw,
            units.as_ptr(),
            units.len() as i32,
            options,
            &mut err,
        );
        // applyPattern clears the old set and exposes partial parse results
        // on a syntax error. Return the parser's position even in that case.
        entry.elements = snapshot_unicode_set(host.raw)?;
        entry.pattern = if !u_failure(err) && (0..=units.len() as i32).contains(&consumed) {
            units.truncate(consumed as usize);
            Some((units, options))
        } else {
            None
        };
        Ok(consumed)
    })();
    match result {
        Ok(n) => {
            write_err(status, err);
            n
        }
        Err(code) => {
            write_err(status, code);
            0
        }
    }
}

unsafe fn apply_set_property(
    set: *mut c_void,
    status: *mut i32,
    apply: impl FnOnce(*mut c_void, *mut i32) -> Result<(), i32>,
) {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return;
    }
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = sets.get_mut(&(set as usize)) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return;
    };
    if entry.frozen {
        return;
    }
    let result = (|| {
        let host = TemporaryUnicodeSet::empty()?;
        apply(host.raw, &mut err)?;
        if u_failure(err) {
            return Err(err);
        }
        snapshot_unicode_set(host.raw)
    })();
    match result {
        Ok(elements) => {
            entry.elements = elements;
            entry.pattern = None;
            write_err(status, err);
        }
        Err(code) => write_err(status, code),
    }
}

pub unsafe extern "win64" fn uset_applyIntPropertyValue(
    set: *mut c_void,
    property: i32,
    value: i32,
    status: *mut i32,
) {
    apply_set_property(set, status, |raw, err| {
        let apply = icu_sym!(
            "uset_applyIntPropertyValue",
            unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        apply(raw, property, value, err);
        Ok(())
    });
}

pub unsafe extern "win64" fn uset_applyPropertyAlias(
    set: *mut c_void,
    property: *const u16,
    property_len: i32,
    value: *const u16,
    value_len: i32,
    status: *mut i32,
) {
    apply_set_property(set, status, |raw, err| {
        let apply = icu_sym!(
            "uset_applyPropertyAlias",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, *const u16, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let prop = checked_wide_input(property, property_len)?;
        let val = if value.is_null() && value_len == -1 {
            Vec::new()
        } else {
            checked_wide_input(value, value_len)?
        };
        apply(
            raw,
            prop.as_ptr(),
            prop.len() as i32,
            val.as_ptr(),
            val.len() as i32,
            err,
        );
        Ok(())
    });
}

pub unsafe extern "win64" fn uset_closeOver(set: *mut c_void, attributes: i32) {
    let Some(close_over) = icu_sym!("uset_closeOver", unsafe extern "C" fn(*mut c_void, i32))
    else {
        return;
    };
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = sets.get_mut(&(set as usize)).filter(|s| !s.frozen) else {
        return;
    };
    let Ok(host) = TemporaryUnicodeSet::from_elements(&entry.elements) else {
        return;
    };
    close_over(host.raw, attributes);
    if let Ok(elements) = snapshot_unicode_set(host.raw) {
        entry.elements = elements;
        entry.pattern = None;
    }
}

pub unsafe extern "win64" fn uset_toPattern(
    set: *const c_void,
    result: *mut u16,
    capacity: i32,
    escape: i8,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return 0;
    }
    let Some(format) = icu_sym!(
        "uset_toPattern",
        unsafe extern "C" fn(*const c_void, *mut u16, i32, i8, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let host = {
        let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = sets.get(&(set as usize)) else {
            write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
            return 0;
        };
        // Preserve property expressions and nested patterns until mutation.
        if let Some((text, options)) = &entry.pattern {
            TemporaryUnicodeSet::parse(text, *options, &mut 0)
        } else {
            TemporaryUnicodeSet::from_elements(&entry.elements)
        }
    };
    match host {
        Ok(host) => checked_wide_output(result, capacity, &[], status, 0, |out, cap, err| {
            format(host.raw, out, cap, escape, err)
        }),
        Err(code) => {
            write_err(status, code);
            0
        }
    }
}

// Serialized Unicode sets (Wine 12.0-rc2 include/icu.h, USerializedSet).
// The public record borrows guest memory. Its boundaries alternate between
// inclusive starts and exclusive limits. A missing final limit means 0x110000.
#[repr(C)]
pub struct USerializedSet {
    array: *const u16,
    bmp_length: i32,
    length: i32,
    static_array: [u16; 8],
}

const _: () = assert!(std::mem::size_of::<USerializedSet>() == 32);
const _: () = assert!(std::mem::offset_of!(USerializedSet, static_array) == 16);

unsafe fn set_serialized_header(
    set: *mut USerializedSet,
    array: *const u16,
    bmp: i32,
    length: i32,
) {
    if !array.is_null() {
        std::ptr::addr_of_mut!((*set).array).write_unaligned(array);
    }
    std::ptr::addr_of_mut!((*set).bmp_length).write_unaligned(bmp);
    std::ptr::addr_of_mut!((*set).length).write_unaligned(length);
}

pub unsafe extern "win64" fn uset_getSerializedSet(
    set: *mut USerializedSet,
    src: *const u16,
    src_length: i32,
) -> i8 {
    if !text_span(set, 1, true) {
        return 0;
    }
    if src_length > 0 && text_span(src, src_length as usize, false) {
        let header = src.read_unaligned();
        let len = (header & 0x7fff) as i32;
        let skip = if header & 0x8000 == 0 { 1 } else { 2 };
        if src_length >= len + skip {
            let bmp = if skip == 1 {
                len
            } else {
                src.add(1).read_unaligned() as i32
            };
            // Reject an inconsistent split before allowing either half of a
            // supplementary boundary to be read outside the declared record.
            if bmp <= len && (len - bmp) % 2 == 0 {
                set_serialized_header(set, src.add(skip as usize), bmp, len);
                return 1;
            }
        }
    }
    set_serialized_header(set, std::ptr::null(), 0, 0);
    0
}

pub unsafe extern "win64" fn uset_setSerializedToOne(set: *mut USerializedSet, c: i32) {
    if !text_span(set, 1, true) || !(0..=0x10ffff).contains(&c) {
        return;
    }
    // The embedded storage must point back into the caller's record even
    // when the record is unaligned. Unused slots belong to the caller.
    let array = std::ptr::addr_of_mut!((*set).static_array).cast::<u16>();
    let mut length = 0;
    let mut bmp = 0;
    for boundary in [c, c + 1] {
        if boundary == 0x110000 {
            break;
        }
        if boundary > 0xffff {
            array.add(length).write_unaligned((boundary >> 16) as u16);
            length += 1;
        } else {
            bmp += 1;
        }
        array.add(length).write_unaligned(boundary as u16);
        length += 1;
    }
    set_serialized_header(set, array, bmp, length as i32);
}

struct SerializedBoundaries {
    array: *const u16,
    bmp: usize,
    count: usize,
}

impl SerializedBoundaries {
    unsafe fn from_guest(set: *const USerializedSet) -> Option<Self> {
        if !text_span(set, 1, false) {
            return None;
        }
        // Do not read unused inline slots or an uninitialized array pointer
        // left in a cleared record by uset_getSerializedSet.
        let len = std::ptr::addr_of!((*set).length).read_unaligned();
        let bmp = std::ptr::addr_of!((*set).bmp_length).read_unaligned();
        if !(1..=0x7fff).contains(&len) || !(0..=len).contains(&bmp) || (len - bmp) % 2 != 0 {
            return None;
        }
        let array = std::ptr::addr_of!((*set).array).read_unaligned();
        if !text_span(array, len as usize, false) {
            return None;
        }
        Some(Self {
            array,
            bmp: bmp as usize,
            count: ((len + bmp) / 2) as usize,
        })
    }

    unsafe fn at(&self, i: usize) -> u32 {
        if i >= self.count {
            0x110000
        } else if i < self.bmp {
            self.array.add(i).read_unaligned() as u32
        } else {
            let pair = self.array.add(2 * i - self.bmp);
            ((pair.read_unaligned() as u32) << 16) | pair.add(1).read_unaligned() as u32
        }
    }
}

pub unsafe extern "win64" fn uset_serializedContains(set: *const USerializedSet, c: i32) -> i8 {
    if !(0..=0x10ffff).contains(&c) {
        return 0;
    }
    let Some(bounds) = SerializedBoundaries::from_guest(set) else {
        return 0;
    };
    // Upper bound over *code points*, including ranges crossing U+FFFF.
    let (mut lo, mut hi) = (0, bounds.count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if bounds.at(mid) <= c as u32 {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (lo & 1) as i8
}

pub unsafe extern "win64" fn uset_getSerializedRangeCount(set: *const USerializedSet) -> i32 {
    SerializedBoundaries::from_guest(set).map_or(0, |bounds| bounds.count.div_ceil(2) as i32)
}

pub unsafe extern "win64" fn uset_getSerializedRange(
    set: *const USerializedSet,
    index: i32,
    start: *mut i32,
    end: *mut i32,
) -> i8 {
    if index < 0 || !text_span(start, 1, true) || !text_span(end, 1, true) {
        return 0;
    }
    let Some(bounds) = SerializedBoundaries::from_guest(set) else {
        return 0;
    };
    let i = 2 * index as usize;
    if i >= bounds.count {
        return 0;
    }
    let (low, limit) = (bounds.at(i), bounds.at(i + 1));
    if low >= limit || limit > 0x110000 {
        return 0;
    }
    start.write_unaligned(low as i32);
    end.write_unaligned(limit as i32 - 1);
    1
}

// Unicode iterator support. Wine's include/icu.h declares UCharIterator as
// opaque. The public provider ABI is defined by ICU unicode/uiter.h, including
// the UTF-8 offset/half-surrogate encoding of the opaque 32-bit state.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UCharIterator {
    context: *const c_void,
    length: i32,
    start: i32,
    index: i32,
    limit: i32,
    reserved: i32,
    padding: u32,
    callbacks: [usize; 10],
}

const _: () = assert!(std::mem::size_of::<UCharIterator>() == 112);
const _: () = assert!(std::mem::offset_of!(UCharIterator, callbacks) == 32);

const ITER_UTF16: u8 = 0;
const ITER_BIG_ENDIAN: u8 = 1;
const ITER_UTF8: u8 = 2;

// Indices into UCharIterator's public table, including the unused reservedFn.
const ITER_MOVE: usize = 1;
const ITER_CURRENT: usize = 4;
const ITER_NEXT: usize = 5;
const ITER_PREVIOUS: usize = 6;
const ITER_GET_STATE: usize = 8;
const ITER_SET_STATE: usize = 9;

unsafe fn iter_utf8_next(s: *const u8, pos: i32, limit: i32) -> (i32, i32) {
    let lead = s.add(pos as usize).read_unaligned();
    if lead < 0x80 {
        return (lead as i32, pos + 1);
    }
    let (cp, width) = decode_utf8_tail(
        lead,
        s.add(pos as usize + 1),
        (limit - pos - 1) as usize,
        false,
    );
    (utf8_result(cp, -3, width), pos + width as i32)
}

unsafe fn iter_utf8_prev(s: *const u8, pos: i32) -> (i32, i32) {
    let last = s.add((pos - 1) as usize).read_unaligned();
    if last < 0x80 {
        return (last as i32, pos - 1);
    }
    let (cp, begin) = utf8_previous(s, 0, pos - 1, last as i32, false);
    (utf8_result(cp, -3, (pos - begin) as usize), begin)
}

unsafe fn iter_utf8_length(s: *const u8, mut at: i32, end: i32) -> i32 {
    let mut length = 0;
    while at < end {
        let (cp, next) = iter_utf8_next(s, at, end);
        length += if cp > 0xffff { 2 } else { 1 };
        at = next;
    }
    length
}

impl UCharIterator {
    fn valid_utf8(&self) -> bool {
        !self.context.is_null()
            && (0..=self.limit).contains(&self.start)
            && (self.reserved == 0
                || (self.start >= 4 && (0x10000..=0x10ffff).contains(&self.reserved)))
    }

    // For UTF-8, start is the current byte offset, limit the byte length.
    // The UTF-16 position and length can be unknown until explicitly requested.
    unsafe fn utf8_index(&mut self, origin: i32) -> i32 {
        if !self.valid_utf8() {
            return 0;
        }
        match origin {
            0 | 3 => return 0,
            1 => {}
            2 | 4 if self.length >= 0 => return self.length,
            2 | 4 => {}
            _ => return -1,
        }
        let s = self.context.cast::<u8>();
        let pending = (self.reserved != 0) as i32;
        if self.index < 0 {
            self.index = iter_utf8_length(s, 0, self.start) - pending;
        }
        if self.length < 0 && (origin != 1 || self.start == self.limit) {
            self.length = self
                .index
                .saturating_add(pending)
                .saturating_add(iter_utf8_length(s, self.start, self.limit));
        }
        if origin == 1 {
            self.index
        } else {
            self.length
        }
    }

    unsafe fn utf8_forward(&mut self, moving: bool) -> i32 {
        if !self.valid_utf8() {
            return -1;
        }
        let was_pending = self.reserved != 0;
        let unit = if was_pending {
            let trail = 0xdc00 | (self.reserved & 0x3ff);
            self.reserved = 0;
            trail
        } else if self.start < self.limit {
            let (cp, end) = iter_utf8_next(self.context.cast(), self.start, self.limit);
            self.start = end;
            if cp <= 0xffff {
                cp
            } else {
                self.reserved = cp;
                0xd7c0 + (cp >> 10)
            }
        } else {
            return -1;
        };
        if self.index >= 0 {
            self.index = self.index.saturating_add(1);
            if self.start == self.limit && self.length < 0 {
                self.length = self.index.saturating_add((self.reserved != 0) as i32);
            }
        } else if !moving && !was_pending && self.start == self.limit && self.length >= 0 {
            self.index = self.length - (self.reserved != 0) as i32;
        }
        unit
    }

    unsafe fn utf8_backward(&mut self, moving: bool) -> i32 {
        if !self.valid_utf8() || self.start == 0 {
            return -1;
        }
        let (unit, begin) = if self.reserved != 0 {
            let lead = 0xd7c0 + (self.reserved >> 10);
            self.reserved = 0;
            self.start -= 4;
            (lead, self.start)
        } else {
            let (cp, pos) = iter_utf8_prev(self.context.cast(), self.start);
            if cp <= 0xffff {
                self.start = pos;
                (cp, pos)
            } else {
                self.reserved = cp;
                (0xdc00 | (cp & 0x3ff), pos)
            }
        };
        if self.index >= 0 {
            self.index -= 1;
        } else if self.start <= 1 {
            self.index = self.start;
        } else if !moving && begin <= 1 {
            self.index = begin + 1;
        }
        unit
    }

    unsafe fn utf8_move(&mut self, delta: i32, origin: i32) -> i32 {
        if !self.valid_utf8() {
            return 0;
        }
        let target = match origin {
            0 | 3 => Some(delta),
            1 if self.index >= 0 => Some(self.index.saturating_add(delta)),
            1 => None,
            2 | 4 if self.length >= 0 => Some(self.length.saturating_add(delta)),
            2 | 4 => {
                self.start = self.limit;
                self.index = -1;
                self.reserved = 0;
                None
            }
            _ => return -1,
        };
        // Choose the nearest known anchor when the target has a UTF-16
        // index. This also pins out-of-range moves without scanning the text.
        let mut delta = delta;
        if let Some(target) = target {
            let target = if self.length < 0 {
                target.max(0)
            } else {
                target.clamp(0, self.length)
            };
            let from_current = target.saturating_sub(self.index).saturating_abs();
            if self.index < 0 || target == 0 || target < from_current {
                self.start = 0;
                self.index = 0;
                self.reserved = 0;
            }
            if self.length >= 0 && self.length - target < (target - self.index).abs() {
                self.start = self.limit;
                self.index = self.length;
                self.reserved = 0;
            }
            delta = target - self.index;
        }
        if delta > 0 && self.index < 0 && self.length >= 0 && delta >= self.limit - self.start {
            self.start = self.limit;
            self.index = self.length;
            self.reserved = 0;
            return self.index;
        }
        let mut moved = 0;
        for _ in 0..delta.unsigned_abs() {
            let c = if delta < 0 {
                self.utf8_backward(true)
            } else {
                self.utf8_forward(true)
            };
            if c < 0 {
                break;
            }
            moved += 1;
        }
        // With a known length but an unresolved post-restore index (-1),
        // ICU adds the traversed units to that index on reaching the limit.
        if delta > 0 && self.start == self.limit && self.index < 0 && self.length >= 0 {
            self.index += moved;
        }
        if self.index < 0 {
            -2
        } else {
            self.index
        }
    }

    unsafe fn utf8_restore(&mut self, state: u32) -> bool {
        let offset = (state >> 1) as i32;
        let half = state & 1 != 0;
        if offset > self.limit || (half && offset < 4) {
            return false;
        }
        if self.start == offset && (self.reserved != 0) == half {
            return true;
        }
        let pending = if half {
            let (cp, _) = iter_utf8_prev(self.context.cast(), offset);
            if cp <= 0xffff {
                return false;
            }
            cp
        } else {
            0
        };
        self.start = offset;
        self.index = if offset <= 1 { offset } else { -1 };
        self.reserved = pending;
        true
    }

    fn wide_index(&self, origin: i32) -> i32 {
        if self.context.is_null() {
            return 0;
        }
        match origin {
            0 => self.start,
            1 => self.index,
            2 => self.limit,
            3 => 0,
            4 => self.length,
            _ => -1,
        }
    }

    unsafe fn wide_step(&mut self, direction: i32, big_endian: bool) -> i32 {
        if self.context.is_null()
            || self.start < 0
            || !(self.start..=self.limit).contains(&self.index)
        {
            return -1;
        }
        if direction < 0 {
            if self.index == self.start {
                return -1;
            }
            self.index -= 1;
        } else if self.index == self.limit {
            return -1;
        }
        let unit = self
            .context
            .cast::<u16>()
            .add(self.index as usize)
            .read_unaligned();
        if direction > 0 {
            self.index += 1;
        }
        if big_endian {
            u16::from_be(unit) as i32
        } else {
            unit as i32
        }
    }
}

unsafe extern "win64" fn iter_index<const MODE: u8>(p: *mut UCharIterator, origin: i32) -> i32 {
    if p.is_null() {
        return -1;
    }
    let mut it = p.read_unaligned();
    if MODE == ITER_UTF8 {
        let value = it.utf8_index(origin);
        p.write_unaligned(it);
        value
    } else {
        it.wide_index(origin)
    }
}

unsafe extern "win64" fn iter_move<const MODE: u8>(
    p: *mut UCharIterator,
    delta: i32,
    origin: i32,
) -> i32 {
    if p.is_null() {
        return -1;
    }
    let mut it = p.read_unaligned();
    let value = if MODE == ITER_UTF8 {
        it.utf8_move(delta, origin)
    } else {
        let base = it.wide_index(origin);
        if base < 0 || it.start < 0 || it.start > it.limit {
            return -1;
        }
        it.index = base.saturating_add(delta).clamp(it.start, it.limit);
        it.index
    };
    p.write_unaligned(it);
    value
}

unsafe extern "win64" fn iter_has_next<const MODE: u8>(p: *mut UCharIterator) -> i8 {
    if p.is_null() {
        return 0;
    }
    let it = p.read_unaligned();
    if MODE == ITER_UTF8 {
        (it.start < it.limit || it.reserved != 0) as i8
    } else {
        (it.index < it.limit) as i8
    }
}

unsafe extern "win64" fn iter_has_previous<const MODE: u8>(p: *mut UCharIterator) -> i8 {
    if p.is_null() {
        return 0;
    }
    let it = p.read_unaligned();
    if MODE == ITER_UTF8 {
        (it.start > 0) as i8
    } else {
        (it.index > it.start) as i8
    }
}

unsafe extern "win64" fn iter_step<const MODE: u8, const DIR: i32>(p: *mut UCharIterator) -> i32 {
    if p.is_null() {
        return -1;
    }
    let mut it = p.read_unaligned();
    let value = if MODE != ITER_UTF8 {
        it.wide_step(DIR, MODE == ITER_BIG_ENDIAN)
    } else if DIR < 0 {
        it.utf8_backward(false)
    } else {
        it.utf8_forward(false)
    };
    if DIR != 0 {
        p.write_unaligned(it);
    }
    value
}

unsafe extern "win64" fn iter_state<const MODE: u8>(p: *const UCharIterator) -> u32 {
    if p.is_null() {
        return u32::MAX;
    }
    let it = p.read_unaligned();
    if it.context.is_null() {
        u32::MAX
    } else if MODE == ITER_UTF8 {
        ((it.start as u32) << 1) | (it.reserved != 0) as u32
    } else {
        it.index as u32
    }
}

unsafe extern "win64" fn iter_restore<const MODE: u8>(
    p: *mut UCharIterator,
    state: u32,
    status: *mut i32,
) {
    if p.is_null() || status.is_null() || u_failure(read_err(status)) {
        return;
    }
    let mut it = p.read_unaligned();
    if it.context.is_null() {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    }
    let valid = if MODE == ITER_UTF8 {
        it.utf8_restore(state)
    } else if state <= i32::MAX as u32 && (it.start..=it.limit).contains(&(state as i32)) {
        it.index = state as i32;
        true
    } else {
        false
    };
    if valid {
        p.write_unaligned(it);
    } else {
        write_err(status, U_INDEX_OUTOFBOUNDS_ERROR);
    }
}

unsafe fn init_iterator<const MODE: u8>(p: *mut UCharIterator, s: *const c_void, length: i32) {
    if !text_span(p, 1, true) {
        return;
    }
    let callbacks = [
        iter_index::<MODE> as *const () as usize,
        iter_move::<MODE> as *const () as usize,
        iter_has_next::<MODE> as *const () as usize,
        iter_has_previous::<MODE> as *const () as usize,
        iter_step::<MODE, 0> as *const () as usize,
        iter_step::<MODE, 1> as *const () as usize,
        iter_step::<MODE, -1> as *const () as usize,
        0,
        iter_state::<MODE> as *const () as usize,
        iter_restore::<MODE> as *const () as usize,
    ];
    for addr in callbacks.into_iter().filter(|&addr| addr != 0) {
        crate::register_native_va(addr as u64, addr);
    }
    let count = if s.is_null() || (MODE == ITER_BIG_ENDIAN && length >= 0 && length % 2 != 0) {
        Err(U_ILLEGAL_ARGUMENT_ERROR)
    } else if MODE == ITER_UTF8 {
        checked_text_len(s.cast::<u8>(), length)
    } else {
        let units = if MODE == ITER_BIG_ENDIAN && length >= 0 {
            length / 2
        } else {
            length
        };
        checked_text_len(s.cast::<u16>(), units)
    };
    let valid = count.is_ok();
    let limit = count.unwrap_or_default() as i32;
    p.write_unaligned(UCharIterator {
        context: if valid { s } else { std::ptr::null() },
        length: if MODE == ITER_UTF8 && limit > 1 {
            -1
        } else {
            limit
        },
        start: 0,
        index: 0,
        limit,
        reserved: 0,
        padding: 0,
        callbacks,
    });
}

pub unsafe extern "win64" fn uiter_setString(iter: *mut UCharIterator, s: *const u16, length: i32) {
    init_iterator::<ITER_UTF16>(iter, s.cast(), length);
}

pub unsafe extern "win64" fn uiter_setUTF16BE(
    iter: *mut UCharIterator,
    s: *const c_char,
    length: i32,
) {
    init_iterator::<ITER_BIG_ENDIAN>(iter, s.cast(), length);
}

pub unsafe extern "win64" fn uiter_setUTF8(
    iter: *mut UCharIterator,
    s: *const c_char,
    length: i32,
) {
    init_iterator::<ITER_UTF8>(iter, s.cast(), length);
}

// Consumers must also work with guest-provided iterators. Only access their
// documented callback slots, always using the guest dispatch and EH barrier.
unsafe fn iterator_callback(iter: *const UCharIterator, slot: usize) -> usize {
    if slot >= 10 || !text_span(iter, 1, false) {
        return 0;
    }
    let address = std::ptr::addr_of!((*iter).callbacks)
        .cast::<usize>()
        .add(slot)
        .read_unaligned();
    if valid_callback(address) { address } else { 0 }
}

unsafe fn iterator_call(iter: *mut UCharIterator, slot: usize) -> i32 {
    let addr = iterator_callback(iter, slot);
    if addr == 0 {
        return -1;
    }
    let value = crate::call_guest8(addr, iter as u64, 0, 0, 0, 0, 0, 0, 0) as i32;
    if (0..=0xffff).contains(&value) {
        value
    } else {
        -1
    }
}

pub unsafe extern "win64" fn uiter_getState(iter: *const UCharIterator) -> u32 {
    let addr = iterator_callback(iter, ITER_GET_STATE);
    if addr == 0 {
        return u32::MAX;
    }
    crate::call_guest8(addr, iter as u64, 0, 0, 0, 0, 0, 0, 0) as u32
}

pub unsafe extern "win64" fn uiter_setState(
    iter: *mut UCharIterator,
    state: u32,
    status: *mut i32,
) {
    if status.is_null() || u_failure(read_err(status)) {
        return;
    }
    if iter.is_null() {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return;
    }
    let addr = iterator_callback(iter, ITER_SET_STATE);
    if addr == 0 {
        write_err(status, U_UNSUPPORTED_ERROR);
        return;
    }
    crate::call_guest8(
        addr,
        iter as u64,
        state as u64,
        status as u64,
        0,
        0,
        0,
        0,
        0,
    );
}

unsafe fn iterator_move_by(iter: *mut UCharIterator, delta: i32, origin: i32) {
    let addr = iterator_callback(iter, ITER_MOVE);
    if addr != 0 {
        crate::call_guest8(
            addr,
            iter as u64,
            delta as u32 as u64,
            origin as u64,
            0,
            0,
            0,
            0,
            0,
        );
    }
}

pub unsafe extern "win64" fn uiter_current32(iter: *mut UCharIterator) -> i32 {
    let c = iterator_call(iter, ITER_CURRENT);
    if (0xd800..=0xdbff).contains(&c) {
        iterator_move_by(iter, 1, 1);
        let trail = iterator_call(iter, ITER_CURRENT);
        iterator_move_by(iter, -1, 1);
        if (0xdc00..=0xdfff).contains(&trail) {
            return join_surrogates(c as u16, trail as u16);
        }
    } else if (0xdc00..=0xdfff).contains(&c) {
        let lead = iterator_call(iter, ITER_PREVIOUS);
        if lead >= 0 {
            iterator_move_by(iter, 1, 1);
            if (0xd800..=0xdbff).contains(&lead) {
                return join_surrogates(lead as u16, c as u16);
            }
        }
    }
    c
}

pub unsafe extern "win64" fn uiter_next32(iter: *mut UCharIterator) -> i32 {
    let c = iterator_call(iter, ITER_NEXT);
    if (0xd800..=0xdbff).contains(&c) {
        let trail = iterator_call(iter, ITER_NEXT);
        if (0xdc00..=0xdfff).contains(&trail) {
            return join_surrogates(c as u16, trail as u16);
        }
        if trail >= 0 {
            iterator_move_by(iter, -1, 1);
        }
    }
    c
}

pub unsafe extern "win64" fn uiter_previous32(iter: *mut UCharIterator) -> i32 {
    let c = iterator_call(iter, ITER_PREVIOUS);
    if (0xdc00..=0xdfff).contains(&c) {
        let lead = iterator_call(iter, ITER_PREVIOUS);
        if (0xd800..=0xdbff).contains(&lead) {
            return join_surrogates(lead as u16, c as u16);
        }
        if lead >= 0 {
            iterator_move_by(iter, 1, 1);
        }
    }
    c
}

unsafe fn iter_order_unit(iter: *mut UCharIterator, unit: i32, previous: i32) -> i32 {
    if ((0xd800..=0xdbff).contains(&unit)
        && (0xdc00..=0xdfff).contains(&iterator_call(iter, ITER_CURRENT)))
        || ((0xdc00..=0xdfff).contains(&unit) && (0xd800..=0xdbff).contains(&previous))
    {
        unit
    } else {
        unit - 0x2800
    }
}

pub unsafe extern "win64" fn u_strCompareIter(
    a: *mut UCharIterator,
    b: *mut UCharIterator,
    code_point_order: i8,
) -> i32 {
    if a == b {
        return 0;
    }
    // UITER_START = 0. A provider is allowed to restrict the iteration range.
    iterator_move_by(a, 0, 0);
    iterator_move_by(b, 0, 0);
    let mut previous = -1;
    loop {
        let x = iterator_call(a, ITER_NEXT);
        let y = iterator_call(b, ITER_NEXT);
        if x != y {
            if code_point_order != 0 && x >= 0xd800 && y >= 0xd800 {
                return iter_order_unit(a, x, previous) - iter_order_unit(b, y, previous);
            }
            return x - y;
        }
        if x < 0 {
            return 0;
        }
        previous = x;
    }
}

// UTF-8 macro support. These entry points receive the byte already fetched
// by the calling macro, with the index just past it (next) or on it (prev).
fn utf8_error(strict: i8, width: usize) -> i32 {
    match strict {
        -3 => 0xfffd,
        ..=-1 => -1,
        _ => match width {
            1 => 0x15,
            2 => 0x9f,
            3 => 0xffff,
            _ => 0x10ffff,
        },
    }
}

fn utf8_result(cp: i32, strict: i8, width: usize) -> i32 {
    let noncharacter = (0xfdd0..=0xfdef).contains(&cp) || (cp & 0xfffe) == 0xfffe;
    if cp < 0 || (strict > 0 && noncharacter) {
        utf8_error(strict, width)
    } else {
        cp
    }
}

pub unsafe extern "win64" fn utf8_nextCharSafeBody(
    s: *const u8,
    index: *mut i32,
    length: i32,
    lead: i32,
    strict: i8,
) -> i32 {
    if s.is_null() || index.is_null() || !(0xc2..=0xf4).contains(&lead) {
        return utf8_error(strict, 1);
    }
    let i = index.read_unaligned();
    let end = if length < 0 { i32::MAX } else { length };
    if i < 0 || i >= end {
        return utf8_error(strict, 1);
    }
    let (cp, width) = decode_utf8_tail(
        lead as u8,
        s.add(i as usize),
        (end - i) as usize,
        strict == -2,
    );
    index.write_unaligned(i + (width - 1) as i32);
    utf8_result(cp, strict, width)
}

// There can be at most three trail bytes. Decode the candidate prefix up to
// the supplied byte, rejecting an extra trail after a complete sequence.
unsafe fn utf8_previous(
    s: *const u8,
    start: i32,
    i: i32,
    trail: i32,
    allow_surrogates: bool,
) -> (i32, i32) {
    if s.is_null() || start < 0 || i <= start || !(0x80..=0xbf).contains(&trail) {
        return (-1, i);
    }
    let mut bytes = [0u8; 4];
    bytes[3] = trail as u8;
    for n in 1..=(i - start).min(3) {
        let candidate = i - n;
        let lead = s.add(candidate as usize).read_unaligned();
        let pos = 3 - n as usize;
        if (0x80..=0xbf).contains(&lead) {
            bytes[pos] = lead;
            continue;
        }
        let (cp, width) = decode_utf8_tail(
            lead,
            bytes.as_ptr().add(pos + 1),
            n as usize,
            allow_surrogates && n == 2,
        );
        if width == n as usize + 1 {
            return (cp, candidate);
        }
        break;
    }
    (-1, i)
}

pub unsafe extern "win64" fn utf8_prevCharSafeBody(
    s: *const u8,
    start: i32,
    index: *mut i32,
    trail: i32,
    strict: i8,
) -> i32 {
    if index.is_null() {
        return utf8_error(strict, 1);
    }
    let i = index.read_unaligned();
    let (cp, pos) = utf8_previous(s, start, i, trail, strict == -2);
    index.write_unaligned(pos);
    utf8_result(cp, strict, (i - pos) as usize + 1)
}

pub unsafe extern "win64" fn utf8_back1SafeBody(s: *const u8, start: i32, i: i32) -> i32 {
    if s.is_null() || start < 0 || i <= start {
        return i;
    }
    let trail = s.add(i as usize).read_unaligned();
    utf8_previous(s, start, i, trail as i32, false).1
}

pub unsafe extern "win64" fn utf8_appendCharSafeBody(
    s: *mut u8,
    i: i32,
    capacity: i32,
    cp: i32,
    is_error: *mut i8,
) -> i32 {
    let available = if !s.is_null() && i >= 0 && i < capacity {
        (capacity - i) as usize
    } else {
        0
    };
    let mut bytes = [0; 4];
    let mut width = if char::from_u32(cp as u32).is_some() {
        encode_multibyte(cp, &mut bytes)
    } else {
        0
    };
    if width == 0 || width > available {
        if !is_error.is_null() {
            is_error.write_unaligned(1);
            return i;
        }
        // The original UTF8_APPEND_CHAR_SAFE macro has no error/status
        // argument. It encodes an error marker that fits in the space left.
        width = match available {
            0 => return i,
            1 => {
                bytes[0] = 0x15;
                1
            }
            2 => encode_multibyte(0x9f, &mut bytes),
            _ => encode_multibyte(0xffff, &mut bytes),
        };
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), s.add(i as usize), width);
    i + width as i32
}

// Invariant-text escapes and callback-backed Unicode escapes share a bounded
// parser. The public offset is committed only once parsing has succeeded.
fn escape_piece(at: &mut impl FnMut(usize) -> Option<u16>, start: usize) -> Option<(i32, usize)> {
    let first = at(start)?;
    let mut i = start + 1;
    let kind = u8::try_from(first).ok();
    let (base, min, max, braced) = match kind {
        Some(b'u') => (16, 4, 4, false),
        Some(b'U') => (16, 8, 8, false),
        Some(b'x') if at(i) == Some(b'{' as u16) => {
            i += 1;
            // ICU's eight-character scan includes the closing brace.
            (16, 1, 7, true)
        }
        Some(b'x') => (16, 1, 2, false),
        Some(b'0'..=b'7') => {
            i -= 1;
            (8, 1, 3, false)
        }
        _ => {
            let cp = match kind {
                Some(b'a') => 7,
                Some(b'b') => 8,
                Some(b't') => 9,
                Some(b'n') => 10,
                Some(b'v') => 11,
                Some(b'f') => 12,
                Some(b'r') => 13,
                Some(b'e') => 27,
                Some(b'c') => {
                    if let Some(unit) = at(i) {
                        i += 1;
                        let mut cp = unit as i32;
                        if is_lead(unit) {
                            if let Some(trail) = at(i).filter(|&u| is_trail(u)) {
                                cp = join_surrogates(unit, trail);
                                i += 1;
                            }
                        }
                        cp & 31
                    } else {
                        first as i32
                    }
                }
                _ => first as i32,
            };
            return Some((cp, i));
        }
    };
    let digits = i;
    let mut cp = 0u32;
    while i - digits < max {
        let Some(unit) = at(i) else { break };
        let Some(digit) = char::from_u32(unit as u32).and_then(|ch| ch.to_digit(base)) else {
            break;
        };
        cp = cp * base + digit;
        i += 1;
    }
    if i - digits < min || cp > 0x10ffff {
        return None;
    }
    if braced {
        if at(i) != Some(b'}' as u16) {
            return None;
        }
        i += 1;
    }
    Some((cp as i32, i))
}

fn unescape_one(mut at: impl FnMut(usize) -> Option<u16>, start: usize) -> Option<(i32, usize)> {
    let (cp, end) = escape_piece(&mut at, start)?;
    if (0xd800..=0xdbff).contains(&cp) {
        // Inspect only one more escape. Recursive lookahead on a long run of
        // lead surrogates is unnecessary and would exhaust the host stack.
        let next = match at(end) {
            Some(u) if u == b'\\' as u16 => escape_piece(&mut at, end + 1),
            Some(u) => Some((u as i32, end + 1)),
            None => None,
        };
        if let Some((trail @ 0xdc00..=0xdfff, after)) = next {
            return Some((join_surrogates(cp as u16, trail as u16), after));
        }
    }
    Some((cp, end))
}

pub unsafe extern "win64" fn u_unescapeAt(
    char_at: usize,
    offset: *mut i32,
    length: i32,
    context: *mut c_void,
) -> i32 {
    if !valid_callback(char_at) || !text_span(offset, 1, true) || length <= 0 {
        return -1;
    }
    let start = offset.read_unaligned();
    if start < 0 || start >= length {
        return -1;
    }
    let at = |i: usize| {
        (i < length as usize && valid_callback(char_at))
            .then(|| crate::call_guest8(char_at, i as u64, context as u64, 0, 0, 0, 0, 0, 0) as u16)
    };
    if let Some((cp, end)) = unescape_one(at, start as usize) {
        if !text_span(offset, 1, true) {
            return -1;
        }
        offset.write_unaligned(end as i32);
        cp
    } else {
        -1
    }
}

pub unsafe extern "win64" fn u_unescape(src: *const c_char, dest: *mut u16, dest_cap: i32) -> i32 {
    let cap = if dest.is_null() {
        0
    } else {
        dest_cap.max(0) as usize
    };
    let at = |i: usize| {
        if src.is_null() {
            return None;
        }
        let b = src.add(i).read_unaligned() as u8;
        (b != 0).then_some(b as u16)
    };
    let mut i = 0;
    let mut needed = 0;
    while let Some(u) = at(i) {
        i += 1;
        let cp = if u == b'\\' as u16 {
            let Some((cp, after)) = unescape_one(at, i) else {
                if cap > 0 {
                    dest.write_unaligned(0);
                }
                return 0;
            };
            i = after;
            cp
        } else {
            u as i32
        };
        if cp > 0xffff {
            if needed + 2 <= cap {
                dest.add(needed)
                    .write_unaligned((0xd7c0 + (cp >> 10)) as u16);
                dest.add(needed + 1)
                    .write_unaligned(0xdc00 | (cp as u16 & 0x3ff));
            }
            needed += 2;
        } else {
            if needed < cap {
                dest.add(needed).write_unaligned(cp as u16);
            }
            needed += 1;
        }
    }
    if needed < cap {
        dest.add(needed).write_unaligned(0);
    }
    i32::try_from(needed).unwrap_or(0)
}

// Dotted-decimal version strings. The wire representation is four unsigned
// bytes. Text always includes the major and minor fields.
fn parse_version(at: impl Fn(usize) -> u8) -> [u8; 4] {
    let mut fields = [0; 4];
    let mut i = 0;
    for field in &mut fields {
        while matches!(at(i), b' ' | b'\t'..=b'\r') {
            i += 1;
        }
        let sign = at(i);
        if matches!(sign, b'+' | b'-') {
            i += 1;
        }
        let start = i;
        let mut n = 0u32;
        let mut overflow = false;
        while let byte @ b'0'..=b'9' = at(i) {
            let digit = (byte - b'0') as u32;
            if let Some(v) = n.checked_mul(10).and_then(|v| v.checked_add(digit)) {
                n = v;
            } else {
                overflow = true;
            }
            i += 1;
        }
        if i == start {
            break;
        }
        *field = if overflow {
            u8::MAX
        } else if sign == b'-' {
            n.wrapping_neg() as u8
        } else {
            n as u8
        };
        if at(i) != b'.' {
            break;
        }
        i += 1;
    }
    fields
}

pub unsafe extern "win64" fn u_versionFromString(version: *mut u8, text: *const c_char) {
    if !version.is_null() {
        let fields = if text.is_null() {
            [0; 4]
        } else {
            parse_version(|i| text.add(i).read_unaligned() as u8)
        };
        version.cast::<[u8; 4]>().write_unaligned(fields);
    }
}

pub unsafe extern "win64" fn u_versionFromUString(version: *mut u8, text: *const u16) {
    if !version.is_null() {
        // ICU copies at most U_MAX_VERSION_STRING_LENGTH invariant characters.
        let fields = parse_version(|i| {
            if i >= 20 || text.is_null() {
                0
            } else {
                u8::try_from(text.add(i).read_unaligned()).unwrap_or(0)
            }
        });
        version.cast::<[u8; 4]>().write_unaligned(fields);
    }
}

pub unsafe extern "win64" fn u_versionToString(version: *const u8, text: *mut c_char) {
    if text.is_null() {
        return;
    }
    if version.is_null() {
        text.write_unaligned(0);
        return;
    }
    let fields = version.cast::<[u8; 4]>().read_unaligned();
    let count = if fields[3] != 0 {
        4
    } else if fields[2] != 0 {
        3
    } else {
        2
    };
    let mut dst = text.cast::<u8>();
    for (i, &value) in fields[..count].iter().enumerate() {
        if i != 0 {
            dst.write_unaligned(b'.');
            dst = dst.add(1);
        }
        if value >= 100 {
            dst.write_unaligned(b'0' + value / 100);
            dst = dst.add(1);
        }
        // ICU tests the remainder after printing hundreds. Thus 101 is
        // rendered as "11", an observable behavior of u_versionToString.
        if value % 100 >= 10 {
            dst.write_unaligned(b'0' + (value / 10) % 10);
            dst = dst.add(1);
        }
        dst.write_unaligned(b'0' + value % 10);
        dst = dst.add(1);
    }
    dst.write_unaligned(0);
}

pub unsafe extern "win64" fn u_getVersion(version_array: *mut u8) {
    if text_span(version_array, 4, true) {
        if let Some(get) = icu_sym!("u_getVersion", unsafe extern "C" fn(*mut u8)) {
            get(version_array);
        }
    }
}

pub unsafe extern "win64" fn u_getUnicodeVersion(version_array: *mut u8) {
    if text_span(version_array, 4, true) {
        if let Some(get) = icu_sym!("u_getUnicodeVersion", unsafe extern "C" fn(*mut u8)) {
            get(version_array);
        }
    }
}

pub unsafe extern "win64" fn u_init(status: *mut i32) {
    with_status(status, (), |err| {
        let init = icu_sym!("u_init", unsafe extern "C" fn(*mut i32))
            .ok_or(U_UNSUPPORTED_ERROR)?;
        init(err);
        Ok(())
    })
}

pub unsafe extern "win64" fn u_cleanup() {
    // As an OS component (Wine 12.0-rc2 libs/icucommon/Makefile.in and
    // ucln_cmn.cpp, ICU_DATA_DIR_WINDOWS), public cleanup preserves all
    // settings. Never unload the process-shared Apple ICU data here.
}

pub unsafe extern "win64" fn u_setMemoryFunctions(
    _context: *const c_void,
    a: usize,
    r: usize,
    f: usize,
    status: *mut i32,
) {
    with_status(status, (), |_| {
        require(a != 0 && r != 0 && f != 0)?;
        // Unlike the bundled ICU allocator in libs/icucommon/cmemory.cpp,
        // Apple's allocator also services host clients. Never install guest
        // callbacks process-wide or claim that they service ICU allocations.
        log::warn!(
            "icu.dll!u_setMemoryFunctions cannot install guest allocators in shared libicucore"
        );
        Err(U_UNSUPPORTED_ERROR)
    });
}

// ---------------------------------------------------------------------------
// Locale APIs (`uloc_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn uloc_getDefault() -> *const c_char {
    if let Ok(id) = locale::optional_locale(std::ptr::null()) {
        if !id.is_null() {
            return id;
        }
    }
    icu_sym!("uloc_getDefault", unsafe extern "C" fn() -> *const c_char)
        .map_or(std::ptr::null(), |get| get())
}

pub unsafe extern "win64" fn uloc_setDefault(new_default: *const c_char, status: *mut i32) {
    with_status(status, (), |_| locale::set_default_locale(new_default));
}

type LocaleText = unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32;

// Input and output may alias, e.g. uloc_getParent(id, id, ...). Snapshot
// only the terminated input. The output is byte-aligned by definition, so
// the native operation can write exactly the bytes its ICU contract allows,
// including partial prefixes and missing terminators on exact fits.
unsafe fn locale_input(ptr: *const c_char) -> Result<Vec<c_char>, i32> {
    let mut input = checked_text_input(ptr, -1)?;
    input
        .try_reserve(1)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    input.push(0);
    Ok(input)
}

unsafe fn locale_transform(
    op: Option<LocaleText>,
    id: *const c_char,
    dest: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let op = op.ok_or(U_UNSUPPORTED_ERROR)?;
        output(dest, cap)?;
        let input = locale_input(if id.is_null() { uloc_getDefault() } else { id })?;
        Ok(op(input.as_ptr(), dest, cap, err))
    })
}

pub unsafe extern "win64" fn uloc_getName(
    locale_id: *const c_char,
    name: *mut c_char,
    name_cap: i32,
    status: *mut i32,
) -> i32 {
    locale_transform(
        icu_sym!("uloc_getName", LocaleText),
        locale_id,
        name,
        name_cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_canonicalize(
    locale_id: *const c_char,
    name: *mut c_char,
    name_cap: i32,
    status: *mut i32,
) -> i32 {
    locale_transform(
        icu_sym!("uloc_canonicalize", LocaleText),
        locale_id,
        name,
        name_cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getBaseName(
    locale_id: *const c_char,
    name: *mut c_char,
    name_cap: i32,
    status: *mut i32,
) -> i32 {
    locale_transform(
        icu_sym!("uloc_getBaseName", LocaleText),
        locale_id,
        name,
        name_cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getLanguage(
    locale_id: *const c_char,
    language: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    locale_transform(
        icu_sym!("uloc_getLanguage", LocaleText),
        locale_id,
        language,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getScript(
    locale_id: *const c_char,
    script: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    locale_transform(
        icu_sym!("uloc_getScript", LocaleText),
        locale_id,
        script,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getCountry(
    locale_id: *const c_char,
    country: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    locale_transform(
        icu_sym!("uloc_getCountry", LocaleText),
        locale_id,
        country,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getVariant(
    locale_id: *const c_char,
    variant: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    locale_transform(
        icu_sym!("uloc_getVariant", LocaleText),
        locale_id,
        variant,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getParent(
    locale_id: *const c_char,
    parent: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    locale_transform(
        icu_sym!("uloc_getParent", LocaleText),
        locale_id,
        parent,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_toLanguageTag(
    locale_id: *const c_char,
    langtag: *mut c_char,
    cap: i32,
    strict: i8,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let convert = icu_sym!(
            "uloc_toLanguageTag",
            unsafe extern "C" fn(*const c_char, *mut c_char, i32, i8, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        output(langtag, cap)?;
        // Both tag converters require a source (uloc_tag.cpp).
        let input = locale_input(locale_id)?;
        Ok(convert(input.as_ptr(), langtag, cap, strict, err))
    })
}

pub unsafe extern "win64" fn uloc_forLanguageTag(
    langtag: *const c_char,
    locale_id: *mut c_char,
    cap: i32,
    parsed_len: *mut i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let convert = icu_sym!(
            "uloc_forLanguageTag",
            unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        output(locale_id, cap)?;
        optional_output(parsed_len)?;
        let input = locale_input(langtag)?;
        let mut parsed = -1;
        let len = convert(input.as_ptr(), locale_id, cap, &mut parsed, err);
        // Preflight and overflow still report the valid prefix length.
        if parsed >= 0 && !parsed_len.is_null() {
            parsed_len.write_unaligned(parsed);
        }
        Ok(len)
    })
}

type LocaleCode = unsafe extern "C" fn(*const c_char) -> *const c_char;

unsafe fn locale_iso3(op: Option<LocaleCode>, id: *const c_char) -> *const c_char {
    if let (Some(op), Ok(id)) = (op, locale::optional_locale(id)) {
        return op(id);
    }
    c"".as_ptr()
}

pub unsafe extern "win64" fn uloc_getISO3Language(locale_id: *const c_char) -> *const c_char {
    locale_iso3(icu_sym!("uloc_getISO3Language", LocaleCode), locale_id)
}

pub unsafe extern "win64" fn uloc_getISO3Country(locale_id: *const c_char) -> *const c_char {
    locale_iso3(icu_sym!("uloc_getISO3Country", LocaleCode), locale_id)
}

pub unsafe extern "win64" fn uloc_getLCID(locale_id: *const c_char) -> u32 {
    // Incomplete and absent identifiers have no LCID (uloc.cpp).
    let Ok(id) = required_name(locale_id) else {
        return 0;
    };
    icu_sym!("uloc_getLCID", unsafe extern "C" fn(*const c_char) -> u32).map_or(0, |get| get(id))
}

pub unsafe extern "win64" fn uloc_getLocaleForLCID(
    host_id: u32,
    locale: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let get = icu_sym!(
            "uloc_getLocaleForLCID",
            unsafe extern "C" fn(u32, *mut c_char, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        output(locale, cap)?;
        Ok(get(host_id, locale, cap, err))
    })
}

pub unsafe extern "win64" fn uloc_countAvailable() -> i32 {
    icu_sym!("uloc_countAvailable", unsafe extern "C" fn() -> i32).map_or(0, |count| count())
}

pub unsafe extern "win64" fn uloc_getAvailable(n: i32) -> *const c_char {
    if n < 0 || n >= uloc_countAvailable() {
        return std::ptr::null();
    }
    icu_sym!(
        "uloc_getAvailable",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(std::ptr::null(), |get| get(n))
}

pub unsafe extern "win64" fn uloc_isRightToLeft(locale: *const c_char) -> i8 {
    let Ok(id) = locale::optional_locale(locale) else {
        return 0;
    };
    icu_sym!(
        "uloc_isRightToLeft",
        unsafe extern "C" fn(*const c_char) -> i8
    )
    .map_or(0, |is_rtl| is_rtl(id))
}

// ---------------------------------------------------------------------------
// Character set converters (`ucnv_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ucnv_open(name: *const c_char, status: *mut i32) -> *mut c_void {
    conversion::ucnv_open(name, status)
}

pub unsafe extern "win64" fn ucnv_openU(name: *const u16, status: *mut i32) -> *mut c_void {
    conversion::ucnv_openU(name, status)
}

pub unsafe extern "win64" fn ucnv_close(cnv: *mut c_void) {
    conversion::close_converter(cnv);
}

pub unsafe extern "win64" fn ucnv_reset(cnv: *mut c_void) {
    let Some(_lease) = conversion::converter_lease(cnv) else {
        return;
    };
    if let Some(f) = icu_sym!("ucnv_reset", unsafe extern "C" fn(*mut c_void)) {
        f(cnv);
    }
}

pub unsafe extern "win64" fn ucnv_resetToUnicode(cnv: *mut c_void) {
    let Some(_lease) = conversion::converter_lease(cnv) else {
        return;
    };
    if let Some(f) = icu_sym!("ucnv_resetToUnicode", unsafe extern "C" fn(*mut c_void)) {
        f(cnv);
    }
}

pub unsafe extern "win64" fn ucnv_resetFromUnicode(cnv: *mut c_void) {
    let Some(_lease) = conversion::converter_lease(cnv) else {
        return;
    };
    if let Some(f) = icu_sym!("ucnv_resetFromUnicode", unsafe extern "C" fn(*mut c_void)) {
        f(cnv);
    }
}

pub unsafe extern "win64" fn ucnv_toUChars(
    cnv: *mut c_void,
    dest: *mut u16,
    dest_cap: i32,
    src: *const c_char,
    src_len: i32,
    status: *mut i32,
) -> i32 {
    conversion::ucnv_toUChars(cnv, dest, dest_cap, src, src_len, status)
}

pub unsafe extern "win64" fn ucnv_fromUChars(
    cnv: *mut c_void,
    dest: *mut c_char,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> i32 {
    conversion::ucnv_fromUChars(cnv, dest, dest_cap, src, src_len, status)
}

pub unsafe extern "win64" fn ucnv_convert(
    to_name: *const c_char,
    from_name: *const c_char,
    target: *mut c_char,
    target_cap: i32,
    source: *const c_char,
    source_len: i32,
    status: *mut i32,
) -> i32 {
    conversion::ucnv_convert(to_name, from_name, target, target_cap, source, source_len, status)
}

pub unsafe extern "win64" fn ucnv_getDefaultName() -> *const c_char {
    conversion::ucnv_getDefaultName()
}

pub unsafe extern "win64" fn ucnv_getName(cnv: *const c_void, status: *mut i32) -> *const c_char {
    with_status(status, std::ptr::null(), |err| {
        let _lease = conversion::callback_lease(cnv)?;
        let name = icu_sym!(
            "ucnv_getName",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(name(cnv, err))
    })
}

pub unsafe extern "win64" fn ucnv_getMaxCharSize(cnv: *const c_void) -> i8 {
    let Ok(_lease) = conversion::callback_lease(cnv) else {
        return 0;
    };
    if let Some(f) = icu_sym!(
        "ucnv_getMaxCharSize",
        unsafe extern "C" fn(*const c_void) -> i8
    ) {
        return f(cnv);
    }
    0
}

pub unsafe extern "win64" fn ucnv_getMinCharSize(cnv: *const c_void) -> i8 {
    let Ok(_lease) = conversion::callback_lease(cnv) else {
        return 0;
    };
    if let Some(f) = icu_sym!(
        "ucnv_getMinCharSize",
        unsafe extern "C" fn(*const c_void) -> i8
    ) {
        return f(cnv);
    }
    0
}

pub unsafe extern "win64" fn ucnv_getType(cnv: *const c_void) -> i32 {
    let Ok(_lease) = conversion::callback_lease(cnv) else {
        return -1;
    };
    if let Some(f) = icu_sym!("ucnv_getType", unsafe extern "C" fn(*const c_void) -> i32) {
        return f(cnv);
    }
    -1
}

pub unsafe extern "win64" fn ucnv_countAvailable() -> i32 {
    if let Some(f) = icu_sym!("ucnv_countAvailable", unsafe extern "C" fn() -> i32) {
        return f();
    }
    0
}

pub unsafe extern "win64" fn ucnv_getAvailableName(n: i32) -> *const c_char {
    if let Some(f) = icu_sym!(
        "ucnv_getAvailableName",
        unsafe extern "C" fn(i32) -> *const c_char
    ) {
        return f(n);
    }
    std::ptr::null()
}

// ICU converter aliases ignore punctuation and redundant leading zeros
// within each run of digits (Wine 12.0-rc2 libs/icucommon/ucnv_io.cpp,
// IBM and others, Unicode, Inc. and others, Unicode-DFS-2016).
fn converter_alias_byte(name: &mut &[u8], previous_digit: &mut bool) -> u8 {
    while let Some((&ch, rest)) = name.split_first() {
        *name = rest;
        if ch.is_ascii_alphabetic() {
            *previous_digit = false;
            return ch.to_ascii_lowercase();
        }
        if ch.is_ascii_digit() {
            if ch == b'0' && !*previous_digit && rest.first().is_some_and(u8::is_ascii_digit) {
                continue;
            }
            *previous_digit = true;
            return ch;
        }
        *previous_digit = false;
    }
    0
}

pub unsafe extern "win64" fn ucnv_compareNames(name1: *const c_char, name2: *const c_char) -> i32 {
    let (Ok(left), Ok(right)) = (required_name(name1), required_name(name2)) else {
        return -1;
    };
    if let Some(compare) = icu_sym!(
        "ucnv_compareNames",
        unsafe extern "C" fn(*const c_char, *const c_char) -> i32
    ) {
        return compare(left, right);
    }
    let mut left = std::ffi::CStr::from_ptr(left).to_bytes();
    let mut right = std::ffi::CStr::from_ptr(right).to_bytes();
    let (mut ld, mut rd) = (false, false);
    loop {
        let a = converter_alias_byte(&mut left, &mut ld);
        let b = converter_alias_byte(&mut right, &mut rd);
        if a == 0 || a != b {
            return i32::from(a) - i32::from(b);
        }
    }
}

// ---------------------------------------------------------------------------
// Collation (`ucol_*`)
// ---------------------------------------------------------------------------

// The related ICU declarations and source references are in icu/collation.rs.
// Keep a live native owner through each call, including for collators borrowed
// from UStringSearch. ICU errors are staged for unaligned guest callers.
pub unsafe extern "win64" fn ucol_open(loc: *const c_char, status: *mut i32) -> *mut c_void {
    with_status(status, std::ptr::null_mut(), |err| {
        let loc = locale::optional_locale(loc)?;
        let open = icu_sym!(
            "ucol_open",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close =
            icu_sym!("ucol_close", unsafe extern "C" fn(*mut c_void)).ok_or(U_UNSUPPORTED_ERROR)?;
        let raw = open(loc, err);
        if u_failure(*err) {
            if !raw.is_null() {
                close(raw);
            }
            return Err(*err);
        }
        if raw.is_null() {
            return Err(U_MEMORY_ALLOCATION_ERROR);
        }
        Ok(collation::register_collator(raw))
    })
}

pub unsafe extern "win64" fn ucol_close(coll: *mut c_void) {
    collation::close_collator(coll);
}

// Keep invalid inputs distinct from UCOL_EQUAL until the public result
// type is known. The predicate exports must never report a failed compare
// as equality.
unsafe fn compare_collation_text(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    target: *const u16,
    target_len: i32,
) -> Option<i32> {
    let _pin = collation::pin_collator(coll)?;
    let compare = icu_sym!(
        "ucol_strcoll",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *const u16, i32) -> i32
    )?;
    let source = checked_wide_input(source, source_len).ok()?;
    let target = checked_wide_input(target, target_len).ok()?;
    Some(compare(
        coll,
        collation::input_ptr(&source),
        source.len() as i32,
        collation::input_ptr(&target),
        target.len() as i32,
    ))
}

pub unsafe extern "win64" fn ucol_strcoll(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    target: *const u16,
    target_len: i32,
) -> i32 {
    compare_collation_text(coll, source, source_len, target, target_len).unwrap_or(0)
}

pub unsafe extern "win64" fn ucol_strcollUTF8(
    coll: *const c_void,
    source: *const c_char,
    source_len: i32,
    target: *const c_char,
    target_len: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let _pin = collation::pin_collator(coll).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        let compare = icu_sym!(
            "ucol_strcollUTF8",
            unsafe extern "C" fn(
                *const c_void,
                *const c_char,
                i32,
                *const c_char,
                i32,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        // Byte sequences have alignment 1. Pass checked lengths, allowing
        // ICU to apply its replacement-character policy for malformed UTF-8.
        let a = checked_text_len(source, source_len)?;
        let b = checked_text_len(target, target_len)?;
        Ok(compare(coll, source, a as i32, target, b as i32, err))
    })
}

pub unsafe extern "win64" fn ucol_equal(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    target: *const u16,
    target_len: i32,
) -> i8 {
    i8::from(compare_collation_text(coll, source, source_len, target, target_len) == Some(0))
}

pub unsafe extern "win64" fn ucol_greater(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    target: *const u16,
    target_len: i32,
) -> i8 {
    i8::from(
        compare_collation_text(coll, source, source_len, target, target_len)
            .is_some_and(|order| order > 0),
    )
}

pub unsafe extern "win64" fn ucol_greaterOrEqual(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    target: *const u16,
    target_len: i32,
) -> i8 {
    i8::from(
        compare_collation_text(coll, source, source_len, target, target_len)
            .is_some_and(|order| order >= 0),
    )
}

pub unsafe extern "win64" fn ucol_getStrength(coll: *const c_void) -> i32 {
    let Some(_pin) = collation::pin_collator(coll) else {
        return -1;
    };
    icu_sym!(
        "ucol_getStrength",
        unsafe extern "C" fn(*const c_void) -> i32
    )
    .map_or(-1, |get| get(coll))
}

pub unsafe extern "win64" fn ucol_setStrength(coll: *mut c_void, strength: i32) {
    let Some(_pin) = collation::pin_collator(coll) else {
        return;
    };
    if let Some(set) = icu_sym!("ucol_setStrength", unsafe extern "C" fn(*mut c_void, i32)) {
        set(coll, strength);
    }
}

pub unsafe extern "win64" fn ucol_getAttribute(
    coll: *const c_void,
    attr: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        let _pin = collation::pin_collator(coll).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        let get = icu_sym!(
            "ucol_getAttribute",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(coll, attr, err))
    })
}

pub unsafe extern "win64" fn ucol_setAttribute(
    coll: *mut c_void,
    attr: i32,
    value: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let _pin = collation::pin_collator(coll).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        let set = icu_sym!(
            "ucol_setAttribute",
            unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        set(coll, attr, value, err);
        Ok(())
    })
}

pub unsafe extern "win64" fn ucol_getSortKey(
    coll: *const c_void,
    source: *const u16,
    source_len: i32,
    result: *mut u8,
    result_len: i32,
) -> i32 {
    let Some(_pin) = collation::pin_collator(coll) else {
        return 0;
    };
    let Some(get) = icu_sym!(
        "ucol_getSortKey",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u8, i32) -> i32
    ) else {
        return 0;
    };
    if output(result, result_len).is_err() {
        return 0;
    }
    let Ok(source) = checked_wide_input(source, source_len) else {
        return 0;
    };
    get(
        coll,
        collation::input_ptr(&source),
        source.len() as i32,
        result,
        result_len,
    )
}

// ---------------------------------------------------------------------------
// Normalization (`unorm2_*`)
// ---------------------------------------------------------------------------

unsafe fn unorm2_call_singleton(
    f: Option<unsafe extern "C" fn(*mut i32) -> *const c_void>,
    status: *mut i32,
) -> *const c_void {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return std::ptr::null();
    }
    let Some(f) = f else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null();
    };
    let p = f(&mut err);
    write_err(status, err);
    scripts::remember_singleton(p, err)
}

pub unsafe extern "win64" fn unorm2_getNFCInstance(status: *mut i32) -> *const c_void {
    unorm2_call_singleton(
        icu_sym!("unorm2_getNFCInstance", unsafe extern "C" fn(*mut i32) -> *const c_void),
        status,
    )
}

pub unsafe extern "win64" fn unorm2_getNFDInstance(status: *mut i32) -> *const c_void {
    unorm2_call_singleton(
        icu_sym!("unorm2_getNFDInstance", unsafe extern "C" fn(*mut i32) -> *const c_void),
        status,
    )
}

pub unsafe extern "win64" fn unorm2_getNFKCInstance(status: *mut i32) -> *const c_void {
    unorm2_call_singleton(
        icu_sym!("unorm2_getNFKCInstance", unsafe extern "C" fn(*mut i32) -> *const c_void),
        status,
    )
}

pub unsafe extern "win64" fn unorm2_getNFKDInstance(status: *mut i32) -> *const c_void {
    unorm2_call_singleton(
        icu_sym!("unorm2_getNFKDInstance", unsafe extern "C" fn(*mut i32) -> *const c_void),
        status,
    )
}

pub unsafe extern "win64" fn unorm2_getNFKCCasefoldInstance(status: *mut i32) -> *const c_void {
    unorm2_call_singleton(
        icu_sym!(
            "unorm2_getNFKCCasefoldInstance",
            unsafe extern "C" fn(*mut i32) -> *const c_void
        ),
        status,
    )
}

pub unsafe extern "win64" fn unorm2_normalize(
    norm2: *const c_void,
    src: *const u16,
    length: i32,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return 0;
    }
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    };
    if capacity < 0
        || (capacity > 0 && dest.is_null())
        || (!src.is_null() && std::ptr::eq(src, dest))
    {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(normalize) = icu_sym!(
        "unorm2_normalize",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let input = match checked_wide_input(src, length) {
        Ok(units) => units,
        Err(err) => {
            write_err(status, err);
            return 0;
        }
    };
    checked_wide_output(dest, capacity, &[], status, 0, |out, cap, err| {
        normalize(norm2, input.as_ptr(), input.len() as i32, out, cap, err)
    })
}

pub unsafe extern "win64" fn unorm2_isNormalized(
    norm2: *const c_void,
    s: *const u16,
    length: i32,
    status: *mut i32,
) -> i8 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    };
    let Some(f) = icu_sym!(
        "unorm2_isNormalized",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> i8
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = match checked_wide_input(s, length) {
        Ok(units) => units,
        Err(code) => {
            write_err(status, code);
            return 0;
        }
    };
    let r = f(norm2, aligned.as_ptr(), aligned.len() as i32, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn unorm2_quickCheck(
    norm2: *const c_void,
    s: *const u16,
    length: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    };
    let Some(f) = icu_sym!(
        "unorm2_quickCheck",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = match checked_wide_input(s, length) {
        Ok(units) => units,
        Err(code) => {
            write_err(status, code);
            return 0;
        }
    };
    let r = f(norm2, aligned.as_ptr(), aligned.len() as i32, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn unorm2_spanQuickCheckYes(
    norm2: *const c_void,
    s: *const u16,
    length: i32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    };
    let Some(f) = icu_sym!(
        "unorm2_spanQuickCheckYes",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let aligned = match checked_wide_input(s, length) {
        Ok(units) => units,
        Err(code) => {
            write_err(status, code);
            return 0;
        }
    };
    let r = f(norm2, aligned.as_ptr(), aligned.len() as i32, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn unorm2_composePair(norm2: *const c_void, a: i32, b: i32) -> i32 {
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        return -1;
    };
    if let Some(f) = icu_sym!(
        "unorm2_composePair",
        unsafe extern "C" fn(*const c_void, i32, i32) -> i32
    ) {
        return f(norm2, a, b);
    }
    -1
}

pub unsafe extern "win64" fn unorm2_getCombiningClass(norm2: *const c_void, c: i32) -> u8 {
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        return 0;
    };
    if let Some(f) = icu_sym!(
        "unorm2_getCombiningClass",
        unsafe extern "C" fn(*const c_void, i32) -> u8
    ) {
        return f(norm2, c);
    }
    0
}

pub unsafe extern "win64" fn unorm2_hasBoundaryBefore(norm2: *const c_void, c: i32) -> i8 {
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        return 0;
    };
    if let Some(f) = icu_sym!(
        "unorm2_hasBoundaryBefore",
        unsafe extern "C" fn(*const c_void, i32) -> i8
    ) {
        return f(norm2, c);
    }
    1
}

pub unsafe extern "win64" fn unorm2_hasBoundaryAfter(norm2: *const c_void, c: i32) -> i8 {
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        return 0;
    };
    if let Some(f) = icu_sym!(
        "unorm2_hasBoundaryAfter",
        unsafe extern "C" fn(*const c_void, i32) -> i8
    ) {
        return f(norm2, c);
    }
    1
}

pub unsafe extern "win64" fn unorm2_isInert(norm2: *const c_void, c: i32) -> i8 {
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        return 0;
    };
    if let Some(f) = icu_sym!("unorm2_isInert", unsafe extern "C" fn(*const c_void, i32) -> i8) {
        return f(norm2, c);
    }
    0
}

pub unsafe extern "win64" fn unorm_compare(
    a: *const u16,
    len_a: i32,
    b: *const u16,
    len_b: i32,
    options: u32,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    if a.is_null() || b.is_null() || len_a < -1 || len_b < -1 {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let Some(compare) = icu_sym!(
        "unorm_compare",
        unsafe extern "C" fn(*const u16, i32, *const u16, i32, u32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    let (a, b) = match (checked_wide_input(a, len_a), checked_wide_input(b, len_b)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(code), _) | (_, Err(code)) => {
            write_err(status, code);
            return 0;
        }
    };
    let result = compare(
        a.as_ptr(),
        a.len() as i32,
        b.as_ptr(),
        b.len() as i32,
        options,
        &mut err,
    );
    write_err(status, err);
    result
}

unsafe fn normalization_append(
    norm2: *const c_void,
    first: *mut u16,
    first_len: i32,
    capacity: i32,
    second: *const u16,
    second_len: i32,
    normalize_second: bool,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return 0;
    }
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    };
    if first_len < -1
        || second_len < -1
        || capacity < 0
        || (first.is_null() && (capacity != 0 || first_len != 0))
        || !text_span(first, capacity as usize, true)
        || (second.is_null() && second_len != 0)
        || (second_len == 0 && first_len > capacity)
        || (!first.is_null() && std::ptr::eq(first, second))
    {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    // ICU binds a writable UnicodeString to first[]. An explicit prefix
    // longer than its capacity cannot be bound for a nonempty append.
    if first_len > capacity {
        if capacity > 0 {
            first.write_unaligned(0);
        }
        write_err(status, U_MEMORY_ALLOCATION_ERROR);
        return 0;
    }
    let first_len = if first_len == -1 {
        match checked_terminated_len(first, capacity as usize) {
            Ok(n) => n as i32,
            Err(err) => {
                write_err(status, err);
                return 0;
            }
        }
    } else {
        first_len
    };
    let (prefix, suffix) = match (
        checked_wide_input(first, first_len),
        checked_wide_input(second, second_len),
    ) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(code), _) | (_, Err(code)) => {
            write_err(status, code);
            return 0;
        }
    };
    type Append =
        unsafe extern "C" fn(*const c_void, *mut u16, i32, i32, *const u16, i32, *mut i32) -> i32;
    let append = if normalize_second {
        icu_sym!("unorm2_normalizeSecondAndAppend", Append)
    } else {
        icu_sym!("unorm2_append", Append)
    };
    let Some(append) = append else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    };
    checked_wide_output(first, capacity, &prefix, status, 0, |out, cap, err| {
        append(
            norm2,
            out,
            first_len,
            cap,
            suffix.as_ptr(),
            suffix.len() as i32,
            err,
        )
    })
}

pub unsafe extern "win64" fn unorm2_append(
    norm2: *const c_void,
    first: *mut u16,
    first_len: i32,
    capacity: i32,
    second: *const u16,
    second_len: i32,
    status: *mut i32,
) -> i32 {
    normalization_append(
        norm2, first, first_len, capacity, second, second_len, false, status,
    )
}

pub unsafe extern "win64" fn unorm2_normalizeSecondAndAppend(
    norm2: *const c_void,
    first: *mut u16,
    first_len: i32,
    capacity: i32,
    second: *const u16,
    second_len: i32,
    status: *mut i32,
) -> i32 {
    normalization_append(
        norm2, first, first_len, capacity, second, second_len, true, status,
    )
}

unsafe fn normalization_decomposition(
    norm2: *const c_void,
    c: i32,
    decomp: *mut u16,
    capacity: i32,
    raw: bool,
    status: *mut i32,
) -> i32 {
    if status.is_null() || u_failure(read_err(status)) {
        return -1;
    }
    let Some(_pin) = scripts::pin_normalizer(norm2) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return -1;
    };
    type Decomposition = unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut i32) -> i32;
    let lookup = if raw {
        icu_sym!("unorm2_getRawDecomposition", Decomposition)
    } else {
        icu_sym!("unorm2_getDecomposition", Decomposition)
    };
    let Some(lookup) = lookup else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return -1;
    };
    checked_wide_output(decomp, capacity, &[], status, -1, |out, cap, err| {
        lookup(norm2, c, out, cap, err)
    })
}

pub unsafe extern "win64" fn unorm2_getRawDecomposition(
    norm2: *const c_void,
    c: i32,
    decomp: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    normalization_decomposition(norm2, c, decomp, cap, true, status)
}

pub unsafe extern "win64" fn unorm2_getDecomposition(
    norm2: *const c_void,
    c: i32,
    decomp: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    normalization_decomposition(norm2, c, decomp, cap, false, status)
}

// ---------------------------------------------------------------------------
// Break iterators (`ubrk_*`) with owned UTF-16 lifetime pinning
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ubrk_open(
    kind: i32,
    locale: *const c_char,
    text: *const u16,
    text_len: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, std::ptr::null_mut(), |err| {
        let loc = locale::optional_locale(locale)?;
        let mut pinned = if text.is_null() && matches!(text_len, 0 | -1) {
            Vec::new()
        } else {
            checked_wide_input(text, text_len)?
        };
        let (key, handle) = if let Some(open) = icu_sym!(
            "ubrk_open",
            unsafe extern "C" fn(i32, *const c_char, *const u16, i32, *mut i32) -> *mut c_void
        ) {
            let close = icu_sym!("ubrk_close", unsafe extern "C" fn(*mut c_void))
                .ok_or(U_UNSUPPORTED_ERROR)?;
            let input = if text.is_null() {
                std::ptr::null()
            } else {
                pinned
                    .try_reserve(1)
                    .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
                pinned.as_ptr()
            };
            let ptr = open(kind, loc, input, pinned.len() as i32, err);
            let ptr = dates::opened(ptr, *err, close)?;
            (
                ptr,
                BreakHandle::Native {
                    ptr,
                    _pinned_text: std::sync::Arc::new(pinned),
                    _pinned_binary: None,
                    _pinned_utext: None,
                    adopted: false,
                },
            )
        } else {
            require((0..=4).contains(&kind))?;
            (
                next_fallback_handle(),
                BreakHandle::Fallback {
                    kind,
                    inner: FallbackBreakIter::new(kind, pinned),
                },
            )
        };
        ubrk_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key as usize, handle);
        Ok(key)
    })
}

pub unsafe extern "win64" fn ubrk_close(bi: *mut c_void) {
    if bi.is_null() {
        return;
    }
    let removed = {
        let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
        if matches!(reg.get(&(bi as usize)), Some(BreakHandle::Native { adopted: true, .. })) {
            return;
        }
        reg.remove(&(bi as usize))
    };
    if let Some(BreakHandle::Native { ptr, .. }) = &removed {
        if let Some(f) = icu_sym!("ubrk_close", unsafe extern "C" fn(*mut c_void)) {
            f(*ptr);
        }
    }
}

pub unsafe extern "win64" fn ubrk_setText(
    bi: *mut c_void,
    text: *const u16,
    text_len: i32,
    status: *mut i32,
) {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return;
    }
    let pinned = match checked_wide_input(text, text_len) {
        Ok(units) => units,
        Err(error) => {
            write_err(status, error);
            return;
        }
    };
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    match reg.get_mut(&(bi as usize)) {
        Some(BreakHandle::Native { ptr, _pinned_text, _pinned_utext, .. }) => {
            if let Some(f) = icu_sym!(
                "ubrk_setText",
                unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32)
            ) {
                f(*ptr, pinned.as_ptr(), pinned.len() as i32, &mut err);
                if !u_failure(err) {
                    *_pinned_text = std::sync::Arc::new(pinned);
                    *_pinned_utext = None;
                }
            } else {
                err = U_UNSUPPORTED_ERROR;
            }
        }
        Some(BreakHandle::Fallback { kind, inner }) => inner.set_text(*kind, pinned),
        None => err = U_ILLEGAL_ARGUMENT_ERROR,
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn ubrk_first(bi: *mut c_void) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        inner.pos_idx = 0;
        return *inner.boundaries.first().unwrap_or(&UBRK_DONE);
    }
    if !reg.contains_key(&(bi as usize)) {
        return UBRK_DONE;
    }
    icu_sym!("ubrk_first", unsafe extern "C" fn(*mut c_void) -> i32)
        .map_or(UBRK_DONE, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_last(bi: *mut c_void) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        inner.pos_idx = inner.boundaries.len().saturating_sub(1);
        return *inner.boundaries.last().unwrap_or(&UBRK_DONE);
    }
    if !reg.contains_key(&(bi as usize)) {
        return UBRK_DONE;
    }
    icu_sym!("ubrk_last", unsafe extern "C" fn(*mut c_void) -> i32)
        .map_or(UBRK_DONE, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_next(bi: *mut c_void) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        if inner.pos_idx + 1 < inner.boundaries.len() {
            inner.pos_idx += 1;
            return inner.boundaries[inner.pos_idx];
        }
        return UBRK_DONE;
    }
    if !reg.contains_key(&(bi as usize)) {
        return UBRK_DONE;
    }
    icu_sym!("ubrk_next", unsafe extern "C" fn(*mut c_void) -> i32)
        .map_or(UBRK_DONE, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_previous(bi: *mut c_void) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        if inner.pos_idx > 0 {
            inner.pos_idx -= 1;
            return inner.boundaries[inner.pos_idx];
        }
        return UBRK_DONE;
    }
    if !reg.contains_key(&(bi as usize)) {
        return UBRK_DONE;
    }
    icu_sym!("ubrk_previous", unsafe extern "C" fn(*mut c_void) -> i32)
        .map_or(UBRK_DONE, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_current(bi: *const c_void) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get(&(bi as usize)) {
        return inner.boundaries.get(inner.pos_idx).copied().unwrap_or(UBRK_DONE);
    }
    if !reg.contains_key(&(bi as usize)) {
        return UBRK_DONE;
    }
    icu_sym!("ubrk_current", unsafe extern "C" fn(*const c_void) -> i32)
        .map_or(UBRK_DONE, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_following(bi: *mut c_void, offset: i32) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        if let Some(idx) = inner.boundaries.iter().position(|&b| b > offset) {
            inner.pos_idx = idx;
            return inner.boundaries[idx];
        }
        return UBRK_DONE;
    }
    if !reg.contains_key(&(bi as usize)) {
        return UBRK_DONE;
    }
    icu_sym!("ubrk_following", unsafe extern "C" fn(*mut c_void, i32) -> i32)
        .map_or(UBRK_DONE, |f| f(bi, offset))
}

pub unsafe extern "win64" fn ubrk_preceding(bi: *mut c_void, offset: i32) -> i32 {
    if bi.is_null() {
        return UBRK_DONE;
    }
    let mut reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get_mut(&(bi as usize)) {
        if let Some(idx) = inner.boundaries.iter().rposition(|&b| b < offset) {
            inner.pos_idx = idx;
            return inner.boundaries[idx];
        }
        return UBRK_DONE;
    }
    if !reg.contains_key(&(bi as usize)) {
        return UBRK_DONE;
    }
    icu_sym!("ubrk_preceding", unsafe extern "C" fn(*mut c_void, i32) -> i32)
        .map_or(UBRK_DONE, |f| f(bi, offset))
}

pub unsafe extern "win64" fn ubrk_isBoundary(bi: *mut c_void, offset: i32) -> i8 {
    if bi.is_null() {
        return 0;
    }
    let reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(BreakHandle::Fallback { inner, .. }) = reg.get(&(bi as usize)) {
        return i8::from(inner.boundaries.contains(&offset));
    }
    if !reg.contains_key(&(bi as usize)) {
        return 0;
    }
    icu_sym!("ubrk_isBoundary", unsafe extern "C" fn(*mut c_void, i32) -> i8)
        .map_or(0, |f| f(bi, offset))
}

pub unsafe extern "win64" fn ubrk_getRuleStatus(bi: *mut c_void) -> i32 {
    let reg = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(reg.get(&(bi as usize)), Some(BreakHandle::Native { .. })) {
        return 0;
    }
    icu_sym!("ubrk_getRuleStatus", unsafe extern "C" fn(*mut c_void) -> i32).map_or(0, |f| f(bi))
}

pub unsafe extern "win64" fn ubrk_countAvailable() -> i32 {
    icu_sym!("ubrk_countAvailable", unsafe extern "C" fn() -> i32).map_or(0, |f| f())
}

pub unsafe extern "win64" fn ubrk_getAvailable(index: i32) -> *const c_char {
    icu_sym!(
        "ubrk_getAvailable",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(std::ptr::null(), |f| f(index))
}

// ---------------------------------------------------------------------------
// Date/Time formatting (`udat_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn udat_open(
    time_style: i32,
    date_style: i32,
    locale: *const c_char,
    tz_id: *const u16,
    tz_id_len: i32,
    pattern: *const u16,
    pattern_len: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, std::ptr::null_mut(), |err| {
        let open = icu_sym!(
            "udat_open",
            unsafe extern "C" fn(
                i32,
                i32,
                *const c_char,
                *const u16,
                i32,
                *const u16,
                i32,
                *mut i32,
            ) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close =
            icu_sym!("udat_close", unsafe extern "C" fn(*mut c_void)).ok_or(U_UNSUPPORTED_ERROR)?;
        // As in udat.cpp, the pattern parameter is used only for
        // UDAT_PATTERN. A style-based call may leave it uninitialized.
        let pattern = if time_style == -2 {
            Some(dates::input(pattern, pattern_len)?)
        } else {
            require((-1..=3).contains(&time_style) && matches!(date_style, -1..=3 | 0x80..=0x83))?;
            None
        };
        let zone = dates::zone_input(tz_id, tz_id_len)?;
        let fmt = open(
            time_style,
            date_style,
            locale::optional_locale(locale)?,
            zone.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
            zone.as_ref().map_or(0, |id| id.len() as i32),
            pattern
                .as_ref()
                .map_or(std::ptr::null(), |pat| pat.as_ptr()),
            pattern.as_ref().map_or(0, |_| pattern_len),
            err,
        );
        Ok(register_date(dates::opened(fmt, *err, close)?, *err))
    })
}

pub unsafe extern "win64" fn udat_close(fmt: *mut c_void) {
    if !take_date(fmt) {
        return;
    }
    if let Some(f) = icu_sym!("udat_close", unsafe extern "C" fn(*mut c_void)) {
        f(fmt);
    }
}

pub unsafe extern "win64" fn udat_clone(fmt: *const c_void, status: *mut i32) -> *mut c_void {
    with_status(status, std::ptr::null_mut(), |err| {
        require(valid_date(fmt))?;
        let clone = icu_sym!(
            "udat_clone",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close =
            icu_sym!("udat_close", unsafe extern "C" fn(*mut c_void)).ok_or(U_UNSUPPORTED_ERROR)?;
        let copied = dates::opened(clone(fmt, err), *err, close)?;
        Ok(register_date(copied, *err))
    })
}

pub unsafe extern "win64" fn udat_toPattern(
    fmt: *const c_void,
    localized: i8,
    result: *mut u16,
    result_len: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_date(fmt))?;
        let get = icu_sym!(
            "udat_toPattern",
            unsafe extern "C" fn(*const c_void, i8, *mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::output(result, result_len, |out| {
            get(fmt, localized, out, result_len, err)
        })
    })
}

pub unsafe extern "win64" fn udat_applyPattern(
    fmt: *mut c_void,
    localized: i8,
    pattern: *const u16,
    pattern_len: i32,
) {
    if !valid_date(fmt) {
        return;
    }
    let Ok(pattern) = dates::input(pattern, pattern_len) else {
        return;
    };
    if let Some(apply) = icu_sym!(
        "udat_applyPattern",
        unsafe extern "C" fn(*mut c_void, i8, *const u16, i32)
    ) {
        apply(fmt, localized, pattern.as_ptr(), pattern_len);
        // A new pattern can replace per-field number formatters, for
        // example the first year of a Japanese calendar era.
        forget_borrowed_numbers(fmt);
    }
}

pub unsafe extern "win64" fn udat_getCalendar(fmt: *const c_void) -> *const c_void {
    if !valid_date(fmt) {
        return std::ptr::null();
    }
    icu_sym!(
        "udat_getCalendar",
        unsafe extern "C" fn(*const c_void) -> *const c_void
    )
    .map_or(std::ptr::null(), |f| borrow_calendar(fmt, f(fmt)))
}

pub unsafe extern "win64" fn udat_setCalendar(fmt: *mut c_void, cal: *const c_void) {
    if !valid_date(fmt) || !valid_calendar(cal) {
        return;
    }
    if let Some(f) = icu_sym!(
        "udat_setCalendar",
        unsafe extern "C" fn(*mut c_void, *const c_void)
    ) {
        f(fmt, cal);
        forget_borrowed_calendars(fmt);
    }
}

pub unsafe extern "win64" fn udat_getNumberFormat(fmt: *const c_void) -> *const c_void {
    if !valid_date(fmt) {
        return std::ptr::null();
    }
    icu_sym!(
        "udat_getNumberFormat",
        unsafe extern "C" fn(*const c_void) -> *const c_void
    )
    .map_or(std::ptr::null(), |f| borrow_number(fmt, f(fmt)))
}

pub unsafe extern "win64" fn udat_setNumberFormat(fmt: *mut c_void, num: *const c_void) {
    if !valid_date(fmt) || !valid_number(num) {
        return;
    }
    if let Some(f) = icu_sym!(
        "udat_setNumberFormat",
        unsafe extern "C" fn(*mut c_void, *const c_void)
    ) {
        f(fmt, num);
        forget_borrowed_numbers(fmt);
    }
}

pub unsafe extern "win64" fn udat_countSymbols(fmt: *const c_void, kind: i32) -> i32 {
    if !valid_date(fmt) || !(0..=27).contains(&kind) {
        return 0;
    }
    icu_sym!(
        "udat_countSymbols",
        unsafe extern "C" fn(*const c_void, i32) -> i32
    )
    .map_or(0, |f| f(fmt, kind))
}

pub unsafe extern "win64" fn udat_getSymbols(
    fmt: *const c_void,
    kind: i32,
    index: i32,
    result: *mut u16,
    result_len: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_date(fmt))?;
        // ICU checks the upper bound of an index but some versions do
        // not check the lower bound. UDAT_LOCALIZED_CHARS is a whole map.
        if !(0..=27).contains(&kind) {
            return Ok(0);
        }
        let index = if kind == 6 { 0 } else { index };
        if index < 0 {
            return Err(U_INDEX_OUTOFBOUNDS_ERROR);
        }
        let get = icu_sym!(
            "udat_getSymbols",
            unsafe extern "C" fn(*const c_void, i32, i32, *mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::output(result, result_len, |out| {
            get(fmt, kind, index, out, result_len, err)
        })
    })
}

// ---------------------------------------------------------------------------
// Number formatting (`unum_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn unum_open(
    style: i32,
    pattern: *const u16,
    pattern_len: i32,
    locale: *const c_char,
    parse_err: *mut UParseError,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, std::ptr::null_mut(), |err| {
        let open = icu_sym!(
            "unum_open",
            unsafe extern "C" fn(
                i32, *const u16, i32, *const c_char, *mut UParseError, *mut i32,
            ) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = icu_sym!("unum_close", unsafe extern "C" fn(*mut c_void))
            .ok_or(U_UNSUPPORTED_ERROR)?;
        let pattern = if pattern.is_null() {
            None
        } else {
            Some(checked_wide_input(pattern, pattern_len)?)
        };
        let locale = locale::optional_locale(locale)?;
        let locale = if locale.is_null() {
            None
        } else {
            Some(std::ffi::CStr::from_ptr(locale).to_owned())
        };
        let locale = numbers::registered_locale(locale)?;
        let fmt = numbers::with_parse_error(parse_err, |detail| {
            open(
                style,
                pattern.as_ref().map_or(std::ptr::null(), |pat| pat.as_ptr()),
                pattern.as_ref().map_or(0, |pat| pat.len() as i32),
                locale.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                detail,
                err,
            )
        })?;
        Ok(register_number(dates::opened(fmt, *err, close)?, *err))
    })
}

pub unsafe extern "win64" fn unum_close(fmt: *mut c_void) {
    if !take_number(fmt) {
        return;
    }
    if let Some(f) = icu_sym!("unum_close", unsafe extern "C" fn(*mut c_void)) {
        f(fmt);
    }
}

pub unsafe extern "win64" fn unum_clone(fmt: *const c_void, status: *mut i32) -> *mut c_void {
    with_status(status, std::ptr::null_mut(), |err| {
        require(valid_number(fmt))?;
        let clone = icu_sym!(
            "unum_clone",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = icu_sym!("unum_close", unsafe extern "C" fn(*mut c_void))
            .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(register_number(dates::opened(clone(fmt, err), *err, close)?, *err))
    })
}

pub unsafe extern "win64" fn unum_format(
    fmt: *const c_void,
    number: i32,
    result: *mut u16,
    result_len: i32,
    pos: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_number(fmt))?;
        optional_output(pos)?;
        let format_value = icu_sym!(
            "unum_format",
            unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::output(result, result_len, |out| {
            dates::field_position(pos, |field| {
                format_value(fmt, number, out, result_len, field, err)
            })
        })
    })
}

pub unsafe extern "win64" fn unum_formatInt64(
    fmt: *const c_void,
    number: i64,
    result: *mut u16,
    result_len: i32,
    pos: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_number(fmt))?;
        optional_output(pos)?;
        let format_value = icu_sym!(
            "unum_formatInt64",
            unsafe extern "C" fn(*const c_void, i64, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::output(result, result_len, |out| {
            dates::field_position(pos, |field| {
                format_value(fmt, number, out, result_len, field, err)
            })
        })
    })
}

pub unsafe extern "win64" fn unum_parse(
    fmt: *const c_void,
    text: *const u16,
    text_len: i32,
    parse_pos: *mut i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        require(valid_number(fmt))?;
        let parse = icu_sym!(
            "unum_parse",
            unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        numbers::parse_number(text, text_len, parse_pos, |units, length, position| {
            parse(fmt, units, length, position, err)
        })
    })
}

pub unsafe extern "win64" fn unum_parseInt64(
    fmt: *const c_void,
    text: *const u16,
    text_len: i32,
    parse_pos: *mut i32,
    status: *mut i32,
) -> i64 {
    with_status(status, 0, |err| {
        require(valid_number(fmt))?;
        let parse = icu_sym!(
            "unum_parseInt64",
            unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32, *mut i32) -> i64
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        numbers::parse_number(text, text_len, parse_pos, |units, length, position| {
            parse(fmt, units, length, position, err)
        })
    })
}

pub unsafe extern "win64" fn unum_getAttribute(fmt: *const c_void, attr: i32) -> i32 {
    if !valid_number(fmt) {
        return -1;
    }
    icu_sym!("unum_getAttribute", unsafe extern "C" fn(*const c_void, i32) -> i32)
        .map_or(-1, |f| f(fmt, attr))
}

pub unsafe extern "win64" fn unum_setAttribute(fmt: *mut c_void, attr: i32, new_val: i32) {
    if !owned_number(fmt) {
        return;
    }
    if let Some(f) = icu_sym!("unum_setAttribute", unsafe extern "C" fn(*mut c_void, i32, i32)) {
        f(fmt, attr, new_val);
    }
}

pub unsafe extern "win64" fn unum_getSymbol(
    fmt: *const c_void,
    symbol: i32,
    buf: *mut u16,
    buf_len: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        require(valid_number(fmt))?;
        let get = icu_sym!(
            "unum_getSymbol",
            unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::output(buf, buf_len, |out| get(fmt, symbol, out, buf_len, err))
    })
}

pub unsafe extern "win64" fn unum_setSymbol(
    fmt: *mut c_void,
    symbol: i32,
    value: *const u16,
    len: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        require(owned_number(fmt) && !value.is_null())?;
        let set = icu_sym!(
            "unum_setSymbol",
            unsafe extern "C" fn(*mut c_void, i32, *const u16, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let value = checked_wide_input(value, len)?;
        set(fmt, symbol, value.as_ptr(), value.len() as i32, err);
        Ok(())
    })
}

pub unsafe extern "win64" fn unum_toPattern(
    fmt: *const c_void,
    is_localized: i8,
    result: *mut u16,
    result_len: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_number(fmt))?;
        let get = icu_sym!(
            "unum_toPattern",
            unsafe extern "C" fn(*const c_void, i8, *mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::output(result, result_len, |out| get(fmt, is_localized, out, result_len, err))
    })
}

// ---------------------------------------------------------------------------
// Calendar (`ucal_*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ucal_open(
    zone_id: *const u16,
    len: i32,
    locale: *const c_char,
    cal_type: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, std::ptr::null_mut(), |err| {
        let open = icu_sym!(
            "ucal_open",
            unsafe extern "C" fn(*const u16, i32, *const c_char, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close =
            icu_sym!("ucal_close", unsafe extern "C" fn(*mut c_void)).ok_or(U_UNSUPPORTED_ERROR)?;
        require(matches!(cal_type, 0 | 1))?;
        let zone = dates::zone_input(zone_id, len)?;
        let cal = open(
            zone.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
            zone.as_ref().map_or(0, |id| id.len() as i32),
            locale::optional_locale(locale)?,
            cal_type,
            err,
        );
        Ok(register_calendar(dates::opened(cal, *err, close)?, *err))
    })
}

pub unsafe extern "win64" fn ucal_close(cal: *mut c_void) {
    if !take_calendar(cal) {
        return;
    }
    if let Some(f) = icu_sym!("ucal_close", unsafe extern "C" fn(*mut c_void)) {
        f(cal);
    }
}

pub unsafe extern "win64" fn ucal_clone(cal: *const c_void, status: *mut i32) -> *mut c_void {
    with_status(status, std::ptr::null_mut(), |err| {
        require(valid_calendar(cal))?;
        let clone = icu_sym!(
            "ucal_clone",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close =
            icu_sym!("ucal_close", unsafe extern "C" fn(*mut c_void)).ok_or(U_UNSUPPORTED_ERROR)?;
        let copied = dates::opened(clone(cal, err), *err, close)?;
        Ok(register_calendar(copied, *err))
    })
}

pub unsafe extern "win64" fn ucal_get(cal: *const c_void, field: i32, status: *mut i32) -> i32 {
    with_status(status, -1, |err| {
        require(valid_calendar(cal) && (0..dates::UCAL_FIELD_COUNT).contains(&field))?;
        let f = icu_sym!(
            "ucal_get",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, field, err))
    })
}

pub unsafe extern "win64" fn ucal_set(cal: *mut c_void, field: i32, value: i32) {
    if !owned_calendar(cal) || !(0..dates::UCAL_FIELD_COUNT).contains(&field) {
        return;
    }
    if let Some(f) = icu_sym!("ucal_set", unsafe extern "C" fn(*mut c_void, i32, i32)) {
        f(cal, field, value);
    }
}

pub unsafe extern "win64" fn ucal_setDate(
    cal: *mut c_void,
    year: i32,
    month: i32,
    date: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        require(owned_calendar(cal))?;
        let f = icu_sym!(
            "ucal_setDate",
            unsafe extern "C" fn(*mut c_void, i32, i32, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, year, month, date, err))
    })
}

pub unsafe extern "win64" fn ucal_setDateTime(
    cal: *mut c_void,
    year: i32,
    month: i32,
    date: i32,
    hour: i32,
    minute: i32,
    second: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        require(owned_calendar(cal))?;
        let f = icu_sym!(
            "ucal_setDateTime",
            unsafe extern "C" fn(*mut c_void, i32, i32, i32, i32, i32, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, year, month, date, hour, minute, second, err))
    })
}

pub unsafe extern "win64" fn ucal_add(cal: *mut c_void, field: i32, amount: i32, status: *mut i32) {
    with_status(status, (), |err| {
        require(owned_calendar(cal) && (0..dates::UCAL_FIELD_COUNT).contains(&field))?;
        let f = icu_sym!(
            "ucal_add",
            unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, field, amount, err))
    })
}

pub unsafe extern "win64" fn ucal_roll(
    cal: *mut c_void,
    field: i32,
    amount: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        require(owned_calendar(cal) && (0..dates::UCAL_FIELD_COUNT).contains(&field))?;
        let f = icu_sym!(
            "ucal_roll",
            unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, field, amount, err))
    })
}

pub unsafe extern "win64" fn ucal_clear(cal: *mut c_void) {
    if !owned_calendar(cal) {
        return;
    }
    if let Some(f) = icu_sym!("ucal_clear", unsafe extern "C" fn(*mut c_void)) {
        f(cal);
    }
}

pub unsafe extern "win64" fn ucal_clearField(cal: *mut c_void, field: i32) {
    if !owned_calendar(cal) || !(0..dates::UCAL_FIELD_COUNT).contains(&field) {
        return;
    }
    if let Some(f) = icu_sym!("ucal_clearField", unsafe extern "C" fn(*mut c_void, i32)) {
        f(cal, field);
    }
}

pub unsafe extern "win64" fn ucal_isSet(cal: *const c_void, field: i32) -> i8 {
    if !valid_calendar(cal) || !(0..dates::UCAL_FIELD_COUNT).contains(&field) {
        return 0;
    }
    icu_sym!("ucal_isSet", unsafe extern "C" fn(*const c_void, i32) -> i8)
        .map_or(0, |f| f(cal, field))
}

pub unsafe extern "win64" fn ucal_getAttribute(cal: *const c_void, attr: i32) -> i32 {
    if !valid_calendar(cal) || !(0..=4).contains(&attr) {
        return -1;
    }
    icu_sym!(
        "ucal_getAttribute",
        unsafe extern "C" fn(*const c_void, i32) -> i32
    )
    .map_or(-1, |f| f(cal, attr))
}

pub unsafe extern "win64" fn ucal_setAttribute(cal: *mut c_void, attr: i32, new_val: i32) {
    if !owned_calendar(cal) || !(0..=4).contains(&attr) {
        return;
    }
    if let Some(f) = icu_sym!(
        "ucal_setAttribute",
        unsafe extern "C" fn(*mut c_void, i32, i32)
    ) {
        f(cal, attr, new_val);
    }
}

pub unsafe extern "win64" fn ucal_inDaylightTime(cal: *const c_void, status: *mut i32) -> i8 {
    with_status(status, -1, |err| {
        require(valid_calendar(cal))?;
        let f = icu_sym!(
            "ucal_inDaylightTime",
            unsafe extern "C" fn(*const c_void, *mut i32) -> i8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(cal, err))
    })
}

pub unsafe extern "win64" fn ucal_getDefaultTimeZone(
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        if let Some(zone) = dates::default_zone() {
            output(result, cap)?;
            if zone.len() > cap as usize {
                *err = U_BUFFER_OVERFLOW_ERROR;
                return Ok(zone.len() as i32);
            }
            if *err == U_STRING_NOT_TERMINATED_WARNING && zone.len() < cap as usize {
                *err = U_ZERO_ERROR;
            }
            return Ok(write_u16_icu(result, cap, &zone, err));
        }
        let get = icu_sym!(
            "ucal_getDefaultTimeZone",
            unsafe extern "C" fn(*mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        dates::output(result, cap, |out| get(out, cap, err))
    })
}

pub unsafe extern "win64" fn ucal_getTZDataVersion(status: *mut i32) -> *const c_char {
    with_status(status, std::ptr::null(), |err| {
        let get = icu_sym!(
            "ucal_getTZDataVersion",
            unsafe extern "C" fn(*mut i32) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(err))
    })
}

// ---------------------------------------------------------------------------
// IDNA UTS #46 (`uidna_*`)
// ---------------------------------------------------------------------------

// UIDNA and its extended info record follow Wine 12.0-rc2
// libs/icucommon/uts46.cpp (Markus W. Scherer, IBM and others,
// Unicode, Inc. and others, Unicode-DFS-2016, see icu/NOTICE.txt).
fn idna_handles() -> &'static Mutex<std::collections::HashSet<usize>> {
    static HANDLES: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
    HANDLES.get_or_init(Mutex::default)
}

pub unsafe extern "win64" fn uidna_openUTS46(options: u32, status: *mut i32) -> *mut c_void {
    with_status(status, std::ptr::null_mut(), |err| {
        let open = icu_sym!(
            "uidna_openUTS46",
            unsafe extern "C" fn(u32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = icu_sym!("uidna_close", unsafe extern "C" fn(*mut c_void))
            .ok_or(U_UNSUPPORTED_ERROR)?;
        let ptr = dates::opened(open(options, err), *err, close)?;
        idna_handles()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ptr as usize);
        Ok(ptr)
    })
}

pub unsafe extern "win64" fn uidna_close(idna: *mut c_void) {
    if idna_handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(idna as usize))
    {
        if let Some(close) = icu_sym!("uidna_close", unsafe extern "C" fn(*mut c_void)) {
            close(idna);
        }
    }
}

type IdnaMap<T> = unsafe extern "C" fn(
    *const c_void,
    *const T,
    i32,
    *mut T,
    i32,
    *mut UIDNAInfo,
    *mut i32,
) -> i32;

unsafe fn idna_map(
    idna: *const c_void,
    info: *mut UIDNAInfo,
    status: *mut i32,
    run: impl FnOnce(*mut UIDNAInfo, &mut i32) -> Result<i32, i32>,
) -> i32 {
    with_status(status, 0, |err| {
        let live = idna_handles().lock().unwrap_or_else(|e| e.into_inner());
        require(live.contains(&(idna as usize)))?;
        // ICU clears all caller-declared bytes after size. Only advertise
        // the actual size of this host stack variable, then clear any
        // validated extension in guest memory separately.
        let base = std::mem::size_of::<UIDNAInfo>();
        let size = info.cast::<i16>();
        require(text_span(size, 1, false))?;
        let declared = size.read_unaligned();
        require(declared >= base as i16 && text_span(info.cast::<u8>(), declared as usize, true))?;
        let mut local = UIDNAInfo {
            size: base as i16,
            ..UIDNAInfo::default()
        };
        let n = run(&mut local, err)?;
        drop(live);
        local.size = declared;
        info.write_unaligned(local);
        std::ptr::write_bytes(info.cast::<u8>().add(base), 0, declared as usize - base);
        Ok(n)
    })
}

unsafe fn uidna_u16_call(
    sym_fn: Option<IdnaMap<u16>>,
    idna: *const c_void,
    src: *const u16,
    len: i32,
    dest: *mut u16,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    idna_map(idna, info, status, |local, err| {
        let map = sym_fn.ok_or(U_UNSUPPORTED_ERROR)?;
        require(src.is_null() || src != dest)?;
        let text = dates::input(src, len)?;
        let n = (text.len() - 1) as i32;
        dates::output(dest, cap, |out| {
            map(idna, text.as_ptr(), n, out, cap, local, err)
        })
    })
}

unsafe fn uidna_utf8_call(
    sym_fn: Option<IdnaMap<c_char>>,
    idna: *const c_void,
    src: *const c_char,
    len: i32,
    dest: *mut c_char,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    idna_map(idna, info, status, |local, err| {
        let map = sym_fn.ok_or(U_UNSUPPORTED_ERROR)?;
        require(src.is_null() || src != dest)?;
        output(dest, cap)?;
        let mut text = checked_text_input(src, len)?;
        let n = text.len() as i32;
        text.try_reserve(1).map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        text.push(0);
        // ICU's UTF-8 sink accepts byte-aligned targets and may write a
        // partial prefix. Snapshot the source to handle partial overlap.
        Ok(map(idna, text.as_ptr(), n, dest, cap, local, err))
    })
}

pub unsafe extern "win64" fn uidna_labelToASCII(
    idna: *const c_void,
    label: *const u16,
    len: i32,
    dest: *mut u16,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_labelToASCII",
        unsafe extern "C" fn(
            *const c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_u16_call(f, idna, label, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_labelToUnicode(
    idna: *const c_void,
    label: *const u16,
    len: i32,
    dest: *mut u16,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_labelToUnicode",
        unsafe extern "C" fn(
            *const c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_u16_call(f, idna, label, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_nameToASCII(
    idna: *const c_void,
    name: *const u16,
    len: i32,
    dest: *mut u16,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_nameToASCII",
        unsafe extern "C" fn(
            *const c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_u16_call(f, idna, name, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_nameToUnicode(
    idna: *const c_void,
    name: *const u16,
    len: i32,
    dest: *mut u16,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_nameToUnicode",
        unsafe extern "C" fn(
            *const c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_u16_call(f, idna, name, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_labelToASCII_UTF8(
    idna: *const c_void,
    label: *const c_char,
    len: i32,
    dest: *mut c_char,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_labelToASCII_UTF8",
        unsafe extern "C" fn(
            *const c_void,
            *const c_char,
            i32,
            *mut c_char,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_utf8_call(f, idna, label, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_labelToUnicodeUTF8(
    idna: *const c_void,
    label: *const c_char,
    len: i32,
    dest: *mut c_char,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_labelToUnicodeUTF8",
        unsafe extern "C" fn(
            *const c_void,
            *const c_char,
            i32,
            *mut c_char,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_utf8_call(f, idna, label, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_nameToASCII_UTF8(
    idna: *const c_void,
    name: *const c_char,
    len: i32,
    dest: *mut c_char,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_nameToASCII_UTF8",
        unsafe extern "C" fn(
            *const c_void,
            *const c_char,
            i32,
            *mut c_char,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_utf8_call(f, idna, name, len, dest, cap, info, status)
}

pub unsafe extern "win64" fn uidna_nameToUnicodeUTF8(
    idna: *const c_void,
    name: *const c_char,
    len: i32,
    dest: *mut c_char,
    cap: i32,
    info: *mut UIDNAInfo,
    status: *mut i32,
) -> i32 {
    let f = icu_sym!(
        "uidna_nameToUnicodeUTF8",
        unsafe extern "C" fn(
            *const c_void,
            *const c_char,
            i32,
            *mut c_char,
            i32,
            *mut UIDNAInfo,
            *mut i32,
        ) -> i32
    );
    uidna_utf8_call(f, idna, name, len, dest, cap, info, status)
}

// ---------------------------------------------------------------------------
// BiDi (`ubidi_*`), Enumeration (`uenum_*`), and Script (`uscript_*`)
// ---------------------------------------------------------------------------

// Stateless bidirectional text operations. UAX #9 rule L2 reverses runs at
// each embedding level from the highest down to the lowest odd level.
unsafe fn reorder_bidi_levels(levels: *const u8, length: i32, map: *mut i32, logical: bool) {
    if length <= 0
        || !text_span(levels, length as usize, false)
        || !text_span(map, length as usize, true)
    {
        return;
    }
    let n = length as usize;
    let (mut lowest, mut highest) = (126u8, 0u8);
    for i in 0..n {
        let level = levels.add(i).read_unaligned();
        if level > 126 {
            return; // maximum explicit level 125, plus one implicit level
        }
        lowest = lowest.min(level);
        highest = highest.max(level);
    }
    for i in 0..n {
        map.add(i).write_unaligned(i as i32);
    }
    for level in ((lowest | 1)..=highest).rev() {
        let mut i = 0;
        while i < n {
            if levels.add(i).read_unaligned() < level {
                i += 1;
                continue;
            }
            let start = i;
            i += 1;
            while i < n && levels.add(i).read_unaligned() >= level {
                i += 1;
            }
            if logical {
                // Each stored visual position moves to its reflection in
                // this range. Widen the sum before subtracting the old index.
                let sum = (start + i - 1) as i64;
                for j in start..i {
                    let slot = map.add(j);
                    slot.write_unaligned((sum - slot.read_unaligned() as i64) as i32);
                }
            } else {
                for j in 0..(i - start) / 2 {
                    let (a, b) = (map.add(start + j), map.add(i - 1 - j));
                    let old = a.read_unaligned();
                    a.write_unaligned(b.read_unaligned());
                    b.write_unaligned(old);
                }
            }
        }
    }
}

pub unsafe extern "win64" fn ubidi_reorderLogical(levels: *const u8, length: i32, map: *mut i32) {
    reorder_bidi_levels(levels, length, map, true);
}

pub unsafe extern "win64" fn ubidi_reorderVisual(levels: *const u8, length: i32, map: *mut i32) {
    reorder_bidi_levels(levels, length, map, false);
}

pub unsafe extern "win64" fn ubidi_invertMap(src: *const i32, dest: *mut i32, length: i32) {
    if dest.is_null() || length <= 0 || !text_span(src, length as usize, false) {
        return;
    }
    // The destination has max(src) + 1 elements. Insertions and deletions
    // allow this to differ from the source length in either direction.
    let mut max = -1;
    for i in 0..length as usize {
        let index = src.add(i).read_unaligned();
        if index < -1 || index == i32::MAX {
            return;
        }
        max = max.max(index);
    }
    if !text_span(dest, (max + 1) as usize, true) {
        return;
    }
    for i in 0..(max + 1) as usize {
        dest.add(i).write_unaligned(-1); // UBIDI_MAP_NOWHERE
    }
    for i in (0..length as usize).rev() {
        let index = src.add(i).read_unaligned();
        if (0..=max).contains(&index) {
            dest.add(index as usize).write_unaligned(i as i32);
        }
    }
}

fn bidi_format_control(c: i32) -> bool {
    // ICU's reordering option also removes the join controls. Its set is
    // different from the Unicode Bidi_Control binary property.
    matches!(c, 0x200c..=0x200f | 0x202a..=0x202e | 0x2066..=0x2069)
}

unsafe fn previous_utf16_point(s: *const u16, end: usize) -> (i32, usize) {
    let last = s.add(end - 1).read_unaligned();
    if end >= 2 && is_trail(last) {
        let lead = s.add(end - 2).read_unaligned();
        if is_lead(lead) {
            return (join_surrogates(lead, last), end - 2);
        }
    }
    (last as i32, end - 1)
}

pub unsafe extern "win64" fn ubidi_writeReverse(
    src: *const u16,
    length: i32,
    dest: *mut u16,
    capacity: i32,
    options: u16,
    status: *mut i32,
) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return 0;
    }
    if src.is_null() || length < -1 || capacity < 0 || (capacity != 0 && dest.is_null()) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let n = match checked_text_len(src, length) {
        Ok(n) => n,
        Err(err) => {
            write_err(status, err);
            return 0;
        }
    };
    if !text_span(dest, capacity as usize, true) {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    if overlapping_wide(src, n, dest, capacity as usize)
        || (std::ptr::eq(src, dest) && (capacity != 0 || length > 0))
    {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return 0;
    }
    let keep_marks = options & 1 != 0;
    let mirror = options & 2 != 0;
    let remove = options & 8 != 0;
    let mut needed = n;
    if remove {
        for i in 0..n {
            if bidi_format_control(src.add(i).read_unaligned() as i32) {
                needed -= 1;
            }
        }
    }
    if needed > capacity as usize {
        write_err(status, U_BUFFER_OVERFLOW_ERROR);
        return needed as i32;
    }
    let category = icu_sym!("u_charType", unsafe extern "C" fn(i32) -> i8);
    let mapping = icu_sym!("u_charMirror", unsafe extern "C" fn(i32) -> i32);
    if (keep_marks && category.is_none()) || (mirror && mapping.is_none()) {
        write_err(status, U_UNSUPPORTED_ERROR);
        return 0;
    }
    let mut out = Transcode {
        dest,
        capacity: needed,
        needed: 0,
        subchar: -1,
        substitutions: 0,
    };
    let mut end = n;
    while end > 0 {
        let (mut cp, mut start) = previous_utf16_point(src, end);
        while keep_marks && start > 0 && category.is_some_and(|get| matches!(get(cp), 6..=8)) {
            (cp, start) = previous_utf16_point(src, start);
        }
        if !remove || !bidi_format_control(cp) {
            let marks = start + if cp > 0xffff { 2 } else { 1 };
            out.push_point(if mirror {
                mapping.map_or(cp, |get| get(cp))
            } else {
                cp
            });
            for i in marks..end {
                out.push(src.add(i).read_unaligned());
            }
        }
        end = start;
    }
    if needed == capacity as usize {
        err = U_STRING_NOT_TERMINATED_WARNING;
    } else {
        dest.add(needed).write_unaligned(0);
        if err == U_STRING_NOT_TERMINATED_WARNING {
            err = U_ZERO_ERROR;
        }
    }
    write_err(status, err);
    needed as i32
}

pub unsafe extern "win64" fn uenum_close(en: *mut c_void) {
    close_enum(en);
}

pub unsafe extern "win64" fn uenum_count(en: *mut c_void, status: *mut i32) -> i32 {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return -1;
    }
    let Some(f) = icu_sym!(
        "uenum_count",
        unsafe extern "C" fn(*mut c_void, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return -1;
    };
    let Some(count) = with_enum(en, |h| f(h, &mut err)) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return -1;
    };
    write_err(status, err);
    count
}

type EnumNext<T> = unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> *const T;

unsafe fn next_enum<T>(
    en: *mut c_void,
    result_len: *mut i32,
    status: *mut i32,
    next: Option<EnumNext<T>>,
) -> *const T {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return std::ptr::null();
    }
    if optional_output(result_len).is_err() {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null();
    }
    let Some(next) = next else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return std::ptr::null();
    };
    let mut len = 0;
    let Some(item) = with_enum(en, |h| next(h, &mut len, &mut err)) else {
        write_err(status, U_ILLEGAL_ARGUMENT_ERROR);
        return std::ptr::null();
    };
    if !result_len.is_null() && !item.is_null() && !u_failure(err) {
        result_len.write_unaligned(len);
    }
    write_err(status, err);
    item
}

pub unsafe extern "win64" fn uenum_next(
    en: *mut c_void,
    result_len: *mut i32,
    status: *mut i32,
) -> *const c_char {
    next_enum(en, result_len, status, icu_sym!("uenum_next", EnumNext<c_char>))
}

pub unsafe extern "win64" fn uenum_unext(
    en: *mut c_void,
    result_len: *mut i32,
    status: *mut i32,
) -> *const u16 {
    next_enum(en, result_len, status, icu_sym!("uenum_unext", EnumNext<u16>))
}

pub unsafe extern "win64" fn uenum_reset(en: *mut c_void, status: *mut i32) {
    let mut err = read_err(status);
    if status.is_null() || u_failure(err) {
        return;
    }
    if let Some(f) = icu_sym!("uenum_reset", unsafe extern "C" fn(*mut c_void, *mut i32)) {
        if with_enum(en, |h| f(h, &mut err)).is_none() {
            err = U_ILLEGAL_ARGUMENT_ERROR;
        }
    } else {
        err = U_UNSUPPORTED_ERROR;
    }
    write_err(status, err);
}

pub unsafe extern "win64" fn uscript_getScript(codepoint: i32, status: *mut i32) -> i32 {
    let mut err = read_err(status);
    if u_failure(err) {
        return -1;
    }
    let Some(f) = icu_sym!(
        "uscript_getScript",
        unsafe extern "C" fn(i32, *mut i32) -> i32
    ) else {
        write_err(status, U_UNSUPPORTED_ERROR);
        return -1;
    };
    let r = f(codepoint, &mut err);
    write_err(status, err);
    r
}

pub unsafe extern "win64" fn uscript_getName(script_code: i32) -> *const c_char {
    icu_sym!(
        "uscript_getName",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(std::ptr::null(), |f| f(script_code))
}

pub unsafe extern "win64" fn uscript_getShortName(script_code: i32) -> *const c_char {
    icu_sym!(
        "uscript_getShortName",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(std::ptr::null(), |f| f(script_code))
}

pub unsafe extern "win64" fn uscript_isRightToLeft(script_code: i32) -> i8 {
    icu_sym!("uscript_isRightToLeft", unsafe extern "C" fn(i32) -> i8)
        .map_or(0, |f| f(script_code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ffi::CStr;
    use std::ptr::{null, null_mut};

    #[repr(align(8))]
    struct OddBuffer([u8; 96]);

    impl OddBuffer {
        // Force odd addresses for the data, length, status and saved pointers.
        unsafe fn put<T: Copy>(&mut self, values: &[T]) -> *mut T {
            assert!(std::mem::size_of_val(values) < self.0.len());
            let ptr = self.0.as_mut_ptr().add(1).cast::<T>();
            assert_eq!(ptr as usize % 2, 1);
            for (i, &value) in values.iter().enumerate() {
                ptr.add(i).write_unaligned(value);
            }
            ptr
        }
    }

    #[test]
    fn icu_code_point_search_distinguishes_pairs_from_lone_surrogates() {
        unsafe {
            let mut buf = OddBuffer([0xaa; 96]);
            let s = buf.put(&[0xd83du16, 0xde3a, 0x41, 0xd83d, 0xde3a, 0, 0xde3a, 0xd83d]);
            assert_eq!(u_strchr32(s, 0x1f63a), s);
            assert_eq!(u_strrchr32(s, 0x1f63a), s.add(3));
            assert_eq!(u_strrchr32(s, 0), s.add(5));
            assert!(u_strchr(s, 0xd83d).is_null());
            assert!(u_strrchr(s, 0xde3a).is_null());
            assert!(u_strchr32(s, 0x110000).is_null());
            assert!(u_strrchr32(s, -1).is_null());
            assert_eq!(u_memchr32(s, 0xd83d, 1), s);
            assert!(u_memchr32(s, 0x1f63a, 1).is_null());
            assert_eq!(u_memchr(s, 0xde3a, 8), s.add(6));
            assert_eq!(u_memrchr32(s, 0xd83d, 8), s.add(7));
            assert_eq!(u_memrchr(s, 0xde3a, 8), s.add(6));
            assert_eq!(u_strFindFirst(s, 8, s.add(1), 1), s.add(6));
            assert_eq!(u_strFindLast(s, 8, s, 1), s.add(7));
            assert!(u_strFindFirst(s, 5, s.add(1), 2).is_null());
            assert!(u_strFindLast(s, 5, s.add(2), 2).is_null());
            assert_eq!(u_strFindLast(s, -1, s.add(5), -1), s);
            assert_eq!(u_strFindFirst(s, -1, s.add(5), 1), s.add(5));
            assert_eq!(u_countChar32(s, -1), 3);
            assert_eq!(u_countChar32(s, 8), 6);
            assert_eq!(u_strHasMoreChar32Than(s, 8, 5), 1);
            assert_eq!(u_strHasMoreChar32Than(s, 8, 6), 0);
            assert_eq!(u_strHasMoreChar32Than(s, -1, 3), 0);
            assert_eq!(u_strHasMoreChar32Than(s, -1, i32::MAX), 0);
            assert_eq!(u_strHasMoreChar32Than(std::ptr::null(), 0, -1), 1);
        }
    }

    #[test]
    fn icu_code_point_order_respects_count_and_terminators() {
        unsafe {
            let mut a = OddBuffer([0xaa; 96]);
            let mut b = OddBuffer([0xbb; 96]);
            let pair = a.put(&[0xd800u16, 0xdc00, 0]);
            let bmp = b.put(&[0xe000u16, 0]);
            assert!(u_strcmp(pair, bmp) < 0);
            assert!(u_strcmpCodePointOrder(pair, bmp) > 0);
            assert!(u_strncmpCodePointOrder(pair, bmp, 1) < 0);
            assert!(u_strncmpCodePointOrder(pair, bmp, 2) > 0);
            assert_eq!(u_strncmpCodePointOrder(pair, pair, i32::MAX), 0);
            assert_eq!(u_strncmpCodePointOrder(std::ptr::null(), bmp, 0), 0);
            assert!(u_strCompare(pair, 1, bmp, 1, 1) < 0);
            assert!(u_memcmpCodePointOrder(pair, bmp, 2) > 0);
            let a = [0u16, 0xd801];
            let b = [0u16, 0xd800];
            assert_eq!(u_strncmpCodePointOrder(a.as_ptr(), b.as_ptr(), 2), 0);
            assert!(u_memcmpCodePointOrder(a.as_ptr(), b.as_ptr(), 2) > 0);
        }
    }

    #[test]
    fn icu_spans_and_reentrant_tokenizer_return_original_guest_addresses() {
        unsafe {
            let mut buf = OddBuffer([0xaa; 96]);
            let mut set = OddBuffer([0xaa; 96]);
            let mut state = OddBuffer([0xaa; 96]);
            let s = buf.put(&[0xd83du16, 0xde3a, 44, 65, 66, 44, 44, 67, 0]);
            let delimiters = set.put(&[44u16, 0xd83d, 0xde3a, 0]);
            let saved = state.put(&[std::ptr::null_mut::<u16>()]);
            assert_eq!(u_strspn(s, delimiters), 3);
            assert_eq!(u_strcspn(s.add(3), delimiters), 2);
            assert_eq!(u_strpbrk(s.add(3), delimiters), s.add(5));
            assert!(u_strpbrk(s, [0xde3au16, 0].as_ptr()).is_null());
            assert_eq!(u_strtok_r(s, delimiters, saved), s.add(3));
            assert_eq!(saved.read_unaligned(), s.add(6));
            assert_eq!(s.add(5).read_unaligned(), 0);
            assert_eq!(
                u_strtok_r(std::ptr::null_mut(), delimiters, saved),
                s.add(7)
            );
            assert!(saved.read_unaligned().is_null());
            assert!(u_strtok_r(std::ptr::null_mut(), delimiters, saved).is_null());
            assert!(u_strtok_r(s, delimiters, std::ptr::null_mut()).is_null());
            let s = buf.put(&[65u16, 0xd83d, 0xde3a, 66, 0]);
            assert_eq!(u_strtok_r(s, delimiters, saved), s);
            assert_eq!(saved.read_unaligned(), s.add(2));
            assert_eq!(s.add(1).read_unaligned(), 0);
            assert_eq!(s.add(2).read_unaligned(), 0xde3a);
        }
    }

    #[test]
    fn icu_utf32_substitution_preflight_and_unaligned_outputs() {
        unsafe {
            let (mut src, mut dst, mut counts) = (
                OddBuffer([0; 96]),
                OddBuffer([0xaa; 96]),
                OddBuffer([0; 96]),
            );
            let s = src.put(&[65u16, 0xd83d, 0xde3a, 0xd800, 0, 0xdc00]);
            let d = dst.put(&[-1i32; 7]);
            let len = counts.put(&[-9i32, -9, 0]);
            let subs = len.add(1);
            let err = len.add(2);
            assert!(
                u_strToUTF32WithSub(std::ptr::null_mut(), 0, len, s, 6, 0xfffd, subs, err,)
                    .is_null()
            );
            assert_eq!(len.read_unaligned(), 5);
            assert_eq!(subs.read_unaligned(), 2);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            // Incoming failures short-circuit and keep all outputs untouched.
            len.write_unaligned(99);
            assert!(u_strToUTF32WithSub(d, 6, len, s, 6, 0xfffd, subs, err).is_null());
            assert_eq!(len.read_unaligned(), 99);
            assert_eq!(d.read_unaligned(), -1);
            err.write_unaligned(0);
            assert_eq!(u_strToUTF32WithSub(d, 5, len, s, 6, 0xfffd, subs, err), d);
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            for (i, cp) in [65, 0x1f63a, 0xfffd, 0, 0xfffd, -1].into_iter().enumerate() {
                assert_eq!(d.add(i).read_unaligned(), cp);
            }
            assert_eq!(u_strToUTF32WithSub(d, 6, len, s, -1, 0xfffd, subs, err), d);
            assert_eq!(err.read_unaligned(), U_ZERO_ERROR);
            assert_eq!(len.read_unaligned(), 3);
            assert_eq!(subs.read_unaligned(), 1);
            assert_eq!(d.add(3).read_unaligned(), 0);
            assert!(u_strToUTF32(d, 6, len, s, 6, err).is_null());
            assert_eq!(err.read_unaligned(), U_INVALID_CHAR_FOUND);
            assert_eq!(len.read_unaligned(), 3);
        }
    }

    #[test]
    fn icu_utf32_rejects_invalid_arguments_and_never_splits_pairs() {
        unsafe {
            let mut buf = OddBuffer([0; 96]);
            let s = buf.put(&[0x1f63ai32, -1, 0xd800, 0x110000]);
            let mut dest = [0xaaaau16; 10];
            let d = dest.as_mut_ptr();
            let (mut n, mut subs, mut err) = (123, 456, U_ZERO_ERROR);
            assert_eq!(
                u_strFromUTF32WithSub(d, 1, &mut n, s, 1, -1, &mut subs, &mut err),
                d
            );
            assert_eq!(
                (err, n, subs, dest[0]),
                (U_BUFFER_OVERFLOW_ERROR, 2, 0, 0xaaaa)
            );
            err = U_USING_DEFAULT_WARNING;
            u_strFromUTF32WithSub(d, 9, &mut n, s, 4, 0x10000, &mut subs, &mut err);
            assert_eq!((err, n, subs), (U_USING_DEFAULT_WARNING, 8, 3));
            assert_eq!(
                dest,
                [0xd83d, 0xde3a, 0xd800, 0xdc00, 0xd800, 0xdc00, 0xd800, 0xdc00, 0, 0xaaaa]
            );
            for (cap, src, len, sub) in [
                (-1, s.cast_const(), 0, 0),
                (3, std::ptr::null(), -1, -1),
                (3, s.cast_const(), -2, -1),
                (3, s.cast_const(), 1, 0xdfff),
                (3, s.cast_const(), 1, 0x110000),
            ] {
                err = 0;
                assert!(
                    u_strFromUTF32WithSub(d, cap, &mut n, src, len, sub, &mut subs, &mut err)
                        .is_null()
                );
                assert_eq!((err, n, subs), (U_ILLEGAL_ARGUMENT_ERROR, 8, 3));
            }
            err = 0;
            assert!(u_strFromUTF32(d, 9, &mut n, s, 4, &mut err).is_null());
            assert_eq!(err, U_INVALID_CHAR_FOUND);
            err = 0;
            assert!(u_strFromUTF32(
                std::ptr::null_mut(),
                0,
                &mut n,
                std::ptr::null(),
                0,
                &mut err
            )
            .is_null());
            assert_eq!((err, n), (U_STRING_NOT_TERMINATED_WARNING, 0));
        }
    }

    #[test]
    fn icu_java_modified_utf8_encodes_code_units_and_embedded_nul() {
        unsafe {
            let mut buf = OddBuffer([0xaa; 96]);
            let input = [65u16, 0, 0xd83d, 0xde3a, 0xd800];
            let s = buf.put(&input);
            let mut bytes = [0xaau8; 16];
            let d = bytes.as_mut_ptr().cast::<c_char>();
            let (mut n, mut subs, mut err) = (0, 0, U_ZERO_ERROR);
            assert_eq!(u_strToJavaModifiedUTF8(d, 5, &mut n, s, 5, &mut err), d);
            assert_eq!((err, n), (U_BUFFER_OVERFLOW_ERROR, 12));
            assert_eq!(&bytes[..6], &[65, 0xc0, 0x80, 0xaa, 0xaa, 0xaa]);
            err = 0;
            u_strToJavaModifiedUTF8(d, 16, &mut n, s, 5, &mut err);
            assert_eq!((err, n), (0, 12));
            assert_eq!(
                &bytes[..13],
                b"A\xc0\x80\xed\xa0\xbd\xed\xb8\xba\xed\xa0\x80\0"
            );
            let out = buf.put(&[0xaaaau16; 7]);
            assert_eq!(
                u_strFromJavaModifiedUTF8WithSub(out, 6, &mut n, d, -1, -1, &mut subs, &mut err),
                out
            );
            assert_eq!((err, n, subs), (0, 5, 0));
            for (i, value) in input.into_iter().enumerate() {
                assert_eq!(out.add(i).read_unaligned(), value);
            }
            assert_eq!(out.add(5).read_unaligned(), 0);
            assert_eq!(out.add(6).read_unaligned(), 0xaaaa);
            let four = b"\xf0\x9f\x98\xba".as_ptr().cast::<c_char>();
            u_strFromJavaModifiedUTF8WithSub(out, 6, &mut n, four, 4, 0xfffd, &mut subs, &mut err);
            assert_eq!((err, n, subs, out.read_unaligned()), (0, 1, 1, 0xfffd));
            u_strFromJavaModifiedUTF8WithSub(out, 0, &mut n, four, 4, 0x10000, &mut subs, &mut err);
            assert_eq!((err, n, subs), (U_BUFFER_OVERFLOW_ERROR, 1, 1));
            err = 0;
            assert!(u_strFromJavaModifiedUTF8WithSub(
                out, 6, &mut n, four, 4, -1, &mut subs, &mut err
            )
            .is_null());
            assert_eq!((err, subs), (U_INVALID_CHAR_FOUND, 0));
        }
    }

    #[test]
    fn icu_utf8_strict_and_lenient_inputs_have_distinct_contracts() {
        unsafe {
            let bytes = [0xc0u8, 0x80, 0xe2, 0x82, 0];
            let src = bytes.as_ptr().cast::<c_char>();
            let mut dest = [0xaaaau16; 5];
            let d = dest.as_mut_ptr();
            let (mut n, mut subs, mut err) = (0, 0, U_ZERO_ERROR);
            u_strFromUTF8WithSub(d, 4, &mut n, src, 4, 0xfffd, &mut subs, &mut err);
            assert_eq!((err, n, subs), (0, 3, 3));
            assert_eq!(dest, [0xfffd, 0xfffd, 0xfffd, 0, 0xaaaa]);
            assert!(u_strFromUTF8Lenient(d, 3, &mut n, src, 4, &mut err).is_null());
            assert_eq!((err, n), (U_BUFFER_OVERFLOW_ERROR, 4));
            err = 0;
            assert_eq!(u_strFromUTF8Lenient(d, 4, &mut n, src, 4, &mut err), d);
            assert_eq!((err, n), (0, 2));
            assert_eq!(&dest[..3], &[0, 0xfffd, 0]);
            let cp = [0xd83du16, 0xde3a];
            let mut output = [0xaau8; 4];
            u_strToUTF8(
                output.as_mut_ptr().cast(),
                3,
                &mut n,
                cp.as_ptr(),
                2,
                &mut err,
            );
            assert_eq!((err, n), (U_BUFFER_OVERFLOW_ERROR, 4));
            assert_eq!(output, [0xaa; 4]);
        }
    }

    #[test]
    fn icu_utf8_iteration_handles_maximal_prefixes_and_legacy_errors() {
        unsafe {
            let mut storage = OddBuffer([0; 96]);
            let i = storage.put(&[1i32]);
            let s = [0xf0u8, 0x9f, 0x98, 0xba, 0];
            assert_eq!(utf8_nextCharSafeBody(s.as_ptr(), i, -1, 0xf0, -1), 0x1f63a);
            assert_eq!(i.read_unaligned(), 4);
            i.write_unaligned(3);
            assert_eq!(utf8_prevCharSafeBody(s.as_ptr(), 0, i, 0xba, -1), 0x1f63a);
            assert_eq!(i.read_unaligned(), 0);
            assert_eq!(utf8_back1SafeBody(s.as_ptr(), 0, 2), 0);
            assert_eq!(utf8_back1SafeBody(s.as_ptr(), 1, 3), 3);
            for (length, strict, expected) in
                [(1, 0, 0x15), (2, 0, 0x9f), (3, 1, 0xffff), (3, -3, 0xfffd)]
            {
                i.write_unaligned(1);
                assert_eq!(
                    utf8_nextCharSafeBody(s.as_ptr(), i, length, 0xf0, strict),
                    expected
                );
                assert_eq!(i.read_unaligned(), length);
            }
            let surrogate = [0xedu8, 0xa0, 0x80];
            i.write_unaligned(1);
            assert_eq!(
                utf8_nextCharSafeBody(surrogate.as_ptr(), i, 3, 0xed, -1),
                -1
            );
            assert_eq!(i.read_unaligned(), 1);
            assert_eq!(
                utf8_nextCharSafeBody(surrogate.as_ptr(), i, 3, 0xed, -2),
                0xd800
            );
            assert_eq!(i.read_unaligned(), 3);
            i.write_unaligned(1);
            assert_eq!(
                utf8_prevCharSafeBody(surrogate.as_ptr(), 0, i, 0xa0, -2),
                -1
            );
            assert_eq!(i.read_unaligned(), 1);
            i.write_unaligned(2);
            assert_eq!(
                utf8_prevCharSafeBody(surrogate.as_ptr(), 0, i, 0x80, -2),
                0xd800
            );
            assert_eq!(i.read_unaligned(), 0);
            let noncharacter = [0xefu8, 0xb7, 0x90];
            i.write_unaligned(1);
            assert_eq!(
                utf8_nextCharSafeBody(noncharacter.as_ptr(), i, 3, 0xef, 1),
                0xffff
            );
            assert_eq!(i.read_unaligned(), 3);
        }
    }

    #[test]
    fn icu_utf8_append_honors_capacity_and_legacy_marker_mode() {
        unsafe {
            let mut bytes = [0xaau8; 6];
            let mut error = 0;
            let s = bytes.as_mut_ptr();
            assert_eq!(utf8_appendCharSafeBody(s, 1, 4, 0x1f63a, &mut error), 1);
            assert_eq!(error, 1);
            assert_eq!(bytes, [0xaa; 6]);
            assert_eq!(utf8_appendCharSafeBody(s, 1, 5, 0x1f63a, &mut error), 5);
            assert_eq!(bytes, [0xaa, 0xf0, 0x9f, 0x98, 0xba, 0xaa]);
            assert_eq!(error, 1);
            assert_eq!(
                utf8_appendCharSafeBody(s, 1, 3, 0xd800, std::ptr::null_mut()),
                3
            );
            assert_eq!(&bytes[..4], &[0xaa, 0xc2, 0x9f, 0x98]);
            error = 0;
            assert_eq!(utf8_appendCharSafeBody(s, -1, 0, 0x110000, &mut error), -1);
            assert_eq!(error, 1);
        }
    }

    unsafe extern "win64" fn icu_test_char_at(offset: i32, context: *mut c_void) -> u16 {
        context.cast::<u16>().add(offset as usize).read_unaligned()
    }

    #[test]
    fn icu_unescape_at_dispatches_callback_and_preserves_offset_on_failure() {
        unsafe {
            let callback = icu_test_char_at as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let mut text = OddBuffer([0; 96]);
            let mut index = OddBuffer([0; 96]);
            let offset = index.put(&[1i32]);
            let source: Vec<u16> = r"\uD83D\uDE3A\x{110000}".encode_utf16().collect();
            let ctx = text.put(&source).cast::<c_void>();
            let len = source.len() as i32;
            assert_eq!(u_unescapeAt(callback, offset, len, ctx), 0x1f63a);
            assert_eq!(offset.read_unaligned(), 12);
            offset.write_unaligned(13);
            assert_eq!(u_unescapeAt(callback, offset, len, ctx), -1);
            assert_eq!(offset.read_unaligned(), 13);
            offset.write_unaligned(len);
            assert_eq!(u_unescapeAt(callback, offset, len, ctx), -1);
            assert_eq!(offset.read_unaligned(), len);
            assert_eq!(u_unescapeAt(0, offset, len, ctx), -1);
        }
    }

    #[test]
    fn icu_unescape_is_atomic_for_pairs_and_clears_malformed_output() {
        unsafe {
            let mut buf = OddBuffer([0xaa; 96]);
            let dest = buf.put(&[0xaaaau16; 12]);
            let src = b"a\\x{1f63a}\\101\\cB\\e\\n\\x4\\q\0"
                .as_ptr()
                .cast::<c_char>();
            assert_eq!(u_unescape(src, std::ptr::null_mut(), 0), 9);
            assert_eq!(u_unescape(src, dest, 2), 9);
            assert_eq!(dest.read_unaligned(), 97);
            assert_eq!(dest.add(1).read_unaligned(), 0xaaaa);
            assert_eq!(u_unescape(src, dest, 11), 9);
            for (i, u) in [97, 0xd83d, 0xde3a, 65, 2, 27, 10, 4, 113, 0, 0xaaaa]
                .into_iter()
                .enumerate()
            {
                assert_eq!(dest.add(i).read_unaligned(), u);
            }
            for invalid in [
                b"a\\u123\0".as_slice(),
                b"\\U00110000\0",
                b"\\x{}\0",
                b"\\\0",
            ] {
                dest.write_unaligned(0xaaaa);
                assert_eq!(u_unescape(invalid.as_ptr().cast(), dest, 11), 0);
                assert_eq!(dest.read_unaligned(), 0);
            }
        }
    }

    #[test]
    fn shared_icu_rejects_allocator_replacement_and_preserves_status() {
        unsafe {
            let mut status = OddBuffer([0xcc; 96]);
            let err = status.put(&[U_ZERO_ERROR]);
            let context = std::ptr::null();
            for callbacks in [(0, 2, 3), (1, 0, 3), (1, 2, 0)] {
                err.write_unaligned(0);
                u_setMemoryFunctions(context, callbacks.0, callbacks.1, callbacks.2, err);
                assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            }
            err.write_unaligned(U_USING_DEFAULT_WARNING);
            u_setMemoryFunctions(context, 1, 2, 3, err);
            assert_eq!(err.read_unaligned(), U_UNSUPPORTED_ERROR);
            u_setMemoryFunctions(context, 0, 0, 0, err);
            assert_eq!(err.read_unaligned(), U_UNSUPPORTED_ERROR);
            assert_eq!((status.0[0], status.0[5]), (0xcc, 0xcc));

            // No guest callback can take over allocations of later host calls.
            err.write_unaligned(0);
            u_init(err);
            assert!(!u_failure(err.read_unaligned()));
            let mut version = [0xaa; 6];
            u_getVersion(version.as_mut_ptr().add(1));
            assert!((1..0xaa).contains(&version[1]));
            assert_eq!((version[0], version[5]), (0xaa, 0xaa));
            version[1..5].fill(0xaa);
            u_getUnicodeVersion(version.as_mut_ptr().add(1));
            assert!((1..0xaa).contains(&version[1]));
            assert_eq!((version[0], version[5]), (0xaa, 0xaa));
        }
    }

    #[test]
    fn idna_extended_info_is_cleared_to_declared_size_only() {
        unsafe {
            let mut err = 0;
            let handle = uidna_openUTS46(0, &mut err);
            assert!(!handle.is_null() && !u_failure(err));
            let mut record = OddBuffer([0xcc; 96]);
            let info = record.put(&[32i16]).cast::<UIDNAInfo>();
            let mut out = [0x5a_u8; 32];
            let convert = |status, dest| {
                uidna_labelToASCII_UTF8(
                    handle,
                    c"bücher".as_ptr(),
                    -1,
                    dest,
                    32,
                    info,
                    status,
                )
            };
            assert_eq!(convert(&mut err, out.as_mut_ptr().cast()), 13);
            assert_eq!(&out[..14], b"xn--bcher-kva\0");
            assert_eq!(out[14], 0x5a);
            let result = info.read_unaligned();
            assert_eq!((result.size, result.errors), (32, 0));
            assert_eq!((record.0[0], record.0[33]), (0xcc, 0xcc));
            assert!(record.0[17..33].iter().all(|&b| b == 0));

            let mut dest = OddBuffer([0xee; 96]);
            let text = dest.put(&[0x5555u16]);
            let bad_label = to_wide_z("a.b");
            err = 0;
            assert_eq!(
                uidna_labelToASCII(handle, bad_label.as_ptr(), -1, text, 32, info, &mut err),
                3
            );
            assert!(!u_failure(err));
            assert_ne!(info.read_unaligned().errors & 0x200, 0); // UIDNA_ERROR_LABEL_HAS_DOT
            assert_eq!((dest.0[0], dest.0[9]), (0xee, 0xee));

            info.cast::<i16>().write_unaligned(15);
            let before = record.0;
            out.fill(0x5a);
            err = 0;
            assert_eq!(convert(&mut err, out.as_mut_ptr().cast()), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(before, record.0);
            assert_eq!(out, [0x5a; 32]);

            info.cast::<i16>().write_unaligned(16);
            uidna_close(handle);
            uidna_close(handle);
            err = 0;
            assert_eq!(convert(&mut err, out.as_mut_ptr().cast()), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(out, [0x5a; 32]);
        }
    }

    #[test]
    fn case_maps_snapshot_overlaps_and_pin_title_iterator_input() {
        unsafe {
            let mut storage = OddBuffer([0xaa; 96]);
            let input = to_wide_z("straße");
            let src = storage.put(&input);
            let mut err = 0;
            let de = c"de".as_ptr();
            let before = storage.0;
            assert_eq!(u_strToUpper(src.add(1), 3, src, -1, de, &mut err), 7);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(storage.0, before);
            err = 0;
            assert_eq!(u_strToUpper(src, 8, src, -1, de, &mut err), 7);
            assert!(!u_failure(err));
            assert_eq!(read_u16_aligned(src, 8), to_wide_z("STRASSE"));
            assert_eq!((storage.0[0], storage.0[17]), (0xaa, 0xaa));
            let tr = c"tr".as_ptr();
            let src = storage.put(&to_wide_z("Iİ"));
            assert_eq!(u_strToLower(src, 3, src, -1, tr, &mut err), 2);
            assert_eq!(read_u16_aligned(src, 3), to_wide_z("ıi"));

            let en = c"en".as_ptr();
            let iter = ubrk_open(1, en, std::ptr::null(), 0, &mut err);
            assert!(!iter.is_null() && !u_failure(err));
            let src = storage.put(&to_wide_z("aBC dEF"));
            err = 0;
            assert_eq!(u_strToTitle(src, 8, src, -1, iter, en, &mut err), 7);
            assert_eq!(read_u16_aligned(src, 8), to_wide_z("Abc Def"));
            assert_eq!(ubrk_current(iter), 7);
            storage.0.fill(0);
            assert_eq!(ubrk_first(iter), 0);
            assert_eq!(ubrk_next(iter), 3);
            assert_eq!(ubrk_next(iter), 4);
            assert_eq!(ubrk_last(iter), 7);
            ubrk_close(iter);
            err = 0;
            assert_eq!(u_strToTitle(src, 8, src, -1, iter, en, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn successful_termination_clears_only_the_unterminated_warning() {
        unsafe {
            let mut out = [0i8; 4];
            let mut wide = [0u16; 4];
            for (initial, expected) in [
                (U_STRING_NOT_TERMINATED_WARNING, 0),
                (U_USING_FALLBACK_WARNING, U_USING_FALLBACK_WARNING),
            ] {
                let mut err = initial;
                assert_eq!(write_cstr_icu(out.as_mut_ptr(), 4, b"abc", &mut err), 3);
                assert_eq!(err, expected);
                err = initial;
                assert_eq!(write_u16_icu(wide.as_mut_ptr(), 4, &[1, 2, 3], &mut err), 3);
                assert_eq!(err, expected);
            }
        }
    }

    #[test]
    fn icu_versions_parse_four_fields_and_format_a_minimum_of_two() {
        unsafe {
            let (mut buf, mut nums) = (OddBuffer([0xaa; 96]), OddBuffer([0; 96]));
            let source: Vec<u16> = " 72.003.0.255.2\0".encode_utf16().collect();
            let v = nums.put(&[0u8; 4]);
            u_versionFromUString(v, buf.put(&source));
            assert_eq!(&nums.0[..6], &[0, 72, 3, 0, 255, 0]);
            let mut text = [0xaau8; 20];
            u_versionToString(v, text.as_mut_ptr().cast());
            assert_eq!(&text[..11], b"72.3.0.255\0");
            u_versionFromString(v, b"19..5\0".as_ptr().cast());
            assert_eq!(&nums.0[1..5], &[19, 0, 0, 0]);
            u_versionToString(v, text.as_mut_ptr().cast());
            assert_eq!(&text[..5], b"19.0\0");
            u_versionFromString(v, b"101.256.-1\0".as_ptr().cast());
            assert_eq!(&nums.0[1..5], &[101, 0, 255, 0]);
            u_versionToString(v, text.as_mut_ptr().cast());
            assert_eq!(&text[..9], b"11.0.255\0");
        }
    }

    #[test]
    fn icu_iterators_support_unaligned_provider_records_and_utf16_boundaries() {
        unsafe {
            let mut storage = [0xaaaa_aaaa_aaaa_aaaau64; 15];
            let base = storage.as_mut_ptr().cast::<u8>();
            let iter = base.add(1).cast::<UCharIterator>();
            let mut buf = OddBuffer([0; 96]);
            let units = [0x41u16, 0xd83d, 0xde3a, 0xd800, 0x42, 0xdc00, 0, 0x43];
            let text = buf.put(&units);
            uiter_setString(iter, text, units.len() as i32);
            let record = iter.read_unaligned();
            assert_eq!(record.context, text.cast());
            assert_eq!(record.limit, 8);
            assert_eq!(record.callbacks[7], 0);
            assert_eq!(base.read_unaligned(), 0xaa);
            assert_eq!(base.add(113).read_unaligned(), 0xaa);
            assert_eq!(uiter_current32(iter), 65);
            assert_eq!(uiter_getState(iter), 0);
            assert_eq!(uiter_next32(iter), 65);
            assert_eq!(uiter_next32(iter), 0x1f63a);
            assert_eq!(uiter_next32(iter), 0xd800);
            assert_eq!(uiter_next32(iter), 66);
            assert_eq!(uiter_next32(iter), 0xdc00);
            assert_eq!(uiter_next32(iter), 0);
            assert_eq!(uiter_next32(iter), 67);
            assert_eq!(uiter_next32(iter), -1);
            let mut err = 0;
            uiter_setState(iter, 2, &mut err);
            assert_eq!(uiter_current32(iter), 0x1f63a);
            assert_eq!(uiter_getState(iter), 2);
            assert_eq!(uiter_previous32(iter), 0xd83d);
            assert_eq!(uiter_previous32(iter), 65);
            assert_eq!(uiter_previous32(iter), -1);
            uiter_setState(iter, 9, &mut err);
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            assert_eq!(uiter_getState(iter), 0);
            uiter_setState(iter, 1, &mut err);
            assert_eq!(uiter_getState(iter), 0);
            // A borrowed buffer is read on demand, including the provider's
            // restricted iteration range and subsequent edits to the source.
            text.add(3).write_unaligned(0x43);
            let mut record = iter.read_unaligned();
            record.start = 3;
            record.index = 3;
            record.limit = 5;
            iter.write_unaligned(record);
            assert_eq!(uiter_previous32(iter), -1);
            assert_eq!(uiter_next32(iter), 0x43);
            assert_eq!(uiter_next32(iter), 0x42);
            assert_eq!(uiter_next32(iter), -1);
        }
    }

    #[test]
    fn icu_utf8_iterator_preserves_byte_offsets_and_half_surrogate_state() {
        unsafe {
            let mut storage = [0u64; 15];
            let iter = storage
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<UCharIterator>();
            let bytes = b"A\xf0\x9f\x98\xba\xe2\x82B\0";
            uiter_setUTF8(iter, bytes.as_ptr().cast(), -1);
            let callbacks = iter.read_unaligned().callbacks;
            let invoke = |slot: usize, a: i32, b: i32| {
                crate::call_guest8(
                    callbacks[slot],
                    iter as u64,
                    a as u32 as u64,
                    b as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as i32
            };
            assert_eq!(invoke(2, 0, 0) as i8, 1);
            assert_eq!(invoke(3, 0, 0) as i8, 0);
            assert_eq!(invoke(ITER_MOVE, 0, 2), -2);
            assert_eq!(invoke(0, 1, 0), 5);
            assert_eq!(invoke(ITER_MOVE, 2, 0), 2);
            assert_eq!(uiter_getState(iter), 11);
            assert_eq!(uiter_current32(iter), 0x1f63a);
            assert_eq!(uiter_getState(iter), 11);
            assert_eq!(invoke(ITER_NEXT, 0, 0), 0xde3a);
            assert_eq!(uiter_next32(iter), 0xfffd);
            assert_eq!(uiter_next32(iter), 66);
            assert_eq!(uiter_previous32(iter), 66);
            assert_eq!(uiter_previous32(iter), 0xfffd);
            assert_eq!(uiter_previous32(iter), 0x1f63a);
            let mut errbuf = OddBuffer([0; 96]);
            let err = errbuf.put(&[0i32]);
            uiter_setState(iter, 11, err);
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(invoke(0, 1, 0), 2);
            assert_eq!(uiter_previous32(iter), 0xd83d);
            assert_eq!(uiter_getState(iter), 2);
            uiter_setState(iter, 3, err);
            assert_eq!(err.read_unaligned(), U_INDEX_OUTOFBOUNDS_ERROR);
            assert_eq!(uiter_getState(iter), 2);
            assert_eq!(invoke(ITER_MOVE, i32::MAX, 0), 5);
            assert_eq!(invoke(ITER_MOVE, i32::MIN, 1), 0);
        }
    }

    unsafe extern "win64" fn icu_test_custom_current(_iter: *mut UCharIterator) -> i32 {
        0x2603
    }

    #[test]
    fn icu_iterator_comparison_and_custom_providers_use_registered_slots() {
        unsafe {
            let mut a = std::mem::MaybeUninit::<UCharIterator>::uninit();
            let mut b = std::mem::MaybeUninit::<UCharIterator>::uninit();
            let (a, b) = (a.as_mut_ptr(), b.as_mut_ptr());
            let mut buf = OddBuffer([0; 96]);
            let be = buf.put(&[0u8, 65, 0xd8, 0x3d, 0xde, 0x3a, 0, 0]);
            uiter_setUTF16BE(a, be.cast(), -1);
            uiter_setUTF8(b, b"A\xf0\x9f\x98\xba\0".as_ptr().cast(), -1);
            assert_eq!(uiter_next32(a), 65);
            assert_eq!(u_strCompareIter(a, b, 0), 0);
            let bmp = [65u16, 0xe000];
            uiter_setString(b, bmp.as_ptr(), 2);
            assert!(u_strCompareIter(a, b, 0) < 0);
            assert!(u_strCompareIter(a, b, 1) > 0);
            uiter_setUTF16BE(a, be.cast(), 5);
            assert_eq!(uiter_next32(a), -1);
            assert_eq!(uiter_getState(a), u32::MAX);
            let address = icu_test_custom_current as *const () as usize;
            crate::register_native_va(address as u64, address);
            let mut custom = b.read_unaligned();
            custom.callbacks[ITER_CURRENT] = address;
            custom.callbacks[ITER_GET_STATE] = 0;
            custom.callbacks[ITER_SET_STATE] = 0;
            b.write_unaligned(custom);
            assert_eq!(uiter_current32(b), 0x2603);
            assert_eq!(uiter_getState(b), u32::MAX);
            let mut err = 0;
            uiter_setState(b, 0, &mut err);
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            err = 0;
            uiter_setState(std::ptr::null_mut(), 0, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn icu_java_categories_brackets_and_emoji_strings() {
        unsafe {
            assert_eq!(u_isJavaIDStart(0x20ac), 1); // Currency symbol
            assert_eq!(u_isJavaIDStart(0x5f), 1); // Connector punctuation
            assert_eq!(u_isJavaIDStart(0x2162), 0); // Letter number
            assert_eq!(u_isJavaIDPart(0x2162), 1);
            assert_eq!(u_isJavaIDPart(0x0301), 1);
            assert_eq!(u_isJavaIDPart(0x0008), 1);
            assert_eq!(u_isJavaIDPart(0x0009), 0);
            assert_eq!(u_isJavaIDPart(0x200c), 1);
            assert_eq!(u_isJavaSpaceChar(0x00a0), 1);
            assert_eq!(u_isJavaSpaceChar(0x2028), 1);
            assert_eq!(u_isJavaSpaceChar(0x000a), 0);
            assert_eq!(u_getBidiPairedBracket(0x28), 0x29);
            assert_eq!(u_getBidiPairedBracket(0x3c), 0x3c); // Mirrored but not paired
            assert_eq!(ublock_getCode(65), 1); // UBLOCK_BASIC_LATIN
            assert_eq!(ublock_getCode(-1), 0);
            let mut buf = OddBuffer([0xaa; 96]);
            let flag = buf.put(&[0xd83cu16, 0xddfa, 0xd83c, 0xddf8, 0]);
            assert_eq!(u_stringHasBinaryProperty(flag, 2, 57), 1); // UCHAR_EMOJI
            assert_eq!(u_stringHasBinaryProperty(flag, 4, 57), 0);
            assert_eq!(u_stringHasBinaryProperty(flag, -1, 68), 1); // RGI flag sequence
            assert_eq!(u_stringHasBinaryProperty(flag, 0, 68), 0);
            assert_eq!(u_stringHasBinaryProperty(std::ptr::null(), 1, 68), 0);
        }
    }

    unsafe extern "win64" fn icu_test_category(
        context: *mut c_void,
        start: i32,
        limit: i32,
        category: i32,
    ) -> i8 {
        let data = context.cast::<i32>();
        let n = data.read_unaligned() as usize;
        if n >= 2 {
            return 0;
        }
        data.add(1 + n * 3).write_unaligned(start);
        data.add(2 + n * 3).write_unaligned(limit);
        data.add(3 + n * 3).write_unaligned(category);
        data.write_unaligned(n as i32 + 1);
        (n == 0) as i8
    }

    unsafe extern "win64" fn icu_test_name(
        context: *mut c_void,
        cp: i32,
        choice: i32,
        name: *const c_char,
        length: i32,
    ) -> i8 {
        // Reenter the API while enumerating. The result records both the name
        // and the five-argument guest callback ABI without panicking in FFI.
        let data = context.cast::<i32>();
        let n = data.read_unaligned() as usize;
        if n >= 2 {
            return 0;
        }
        let mut err = 0;
        let back = u_charFromName(choice, name, &mut err);
        data.add(1 + n * 3).write_unaligned(cp);
        data.add(2 + n * 3).write_unaligned(back);
        data.add(3 + n * 3).write_unaligned(length);
        data.write_unaligned(n as i32 + 1);
        (n == 0) as i8
    }

    #[test]
    fn icu_category_and_name_enumeration_stop_at_guest_request() {
        unsafe {
            let names = icu_test_name as *const () as usize;
            let categories = icu_test_category as *const () as usize;
            crate::register_native_va(names as u64, names);
            crate::register_native_va(categories as u64, categories);
            let mut buf = OddBuffer([0; 96]);
            let data = buf.put(&[0i32; 8]);
            let err = data.add(7);
            u_enumCharTypes(categories, data.cast());
            for (i, expected) in [2, 0, 32, 15, 32, 33, 12].into_iter().enumerate() {
                assert_eq!(data.add(i).read_unaligned(), expected);
            }
            data.write_unaligned(0);
            u_enumCharNames(65, 90, names, data.cast(), 0, err);
            for (i, expected) in [2, 65, 65, 22, 66, 66, 22, 0].into_iter().enumerate() {
                assert_eq!(data.add(i).read_unaligned(), expected);
            }
            u_enumCharNames(65, 66, 0, data.cast(), 0, err);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            err.write_unaligned(0);
            assert_eq!(
                u_charFromName(0, b"not a name\0".as_ptr().cast(), err),
                0xffff
            );
            assert_eq!(err.read_unaligned(), U_ILLEGAL_CHAR_FOUND);
            err.write_unaligned(0);
            let mut version = [0xaau8; 6];
            u_getDataVersion(version.as_mut_ptr().add(1), err);
            assert_eq!(err.read_unaligned(), 0);
            assert!(version[1] > 0);
            assert_eq!((version[0], version[5]), (0xaa, 0xaa));
        }
    }

    #[test]
    fn icu_shaping_and_casefold_closure_validate_aliasing_and_short_outputs() {
        unsafe {
            let (mut src, mut dst, mut errbuf) = (
                OddBuffer([0; 96]),
                OddBuffer([0xaa; 96]),
                OddBuffer([0; 96]),
            );
            let s = src.put(&[49u16, 50, 51, 0]);
            let d = dst.put(&[0xaaaau16; 5]);
            let err = errbuf.put(&[0i32]);
            assert_eq!(u_shapeArabic(s, -1, s.add(1), 3, 0x20, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(s.add(1).read_unaligned(), 50);
            err.write_unaligned(0);
            assert_eq!(u_shapeArabic(s, -1, d, 2, 0x20, err), 3);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(d.read_unaligned(), 0xaaaa);
            err.write_unaligned(0);
            assert_eq!(u_shapeArabic(s, -1, d, 4, 0x20, err), 3);
            assert_eq!(err.read_unaligned(), 0);
            for (i, u) in [0x0661, 0x0662, 0x0663, 0, 0xaaaa].into_iter().enumerate() {
                assert_eq!(d.add(i).read_unaligned(), u);
            }
            assert_eq!(u_getFC_NFKC_Closure(0x2109, d, 1, err), 2);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(d.read_unaligned(), 0x0661);
            err.write_unaligned(0);
            assert_eq!(u_getFC_NFKC_Closure(0x2109, d, 2, err), 2);
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(
                (d.read_unaligned(), d.add(1).read_unaligned()),
                (0xb0, 0x66)
            );
        }
    }

    #[test]
    fn icu_normalization_append_merges_boundaries_and_preserves_short_prefix() {
        unsafe {
            let mut err = 0;
            let nfc = unorm2_getNFCInstance(&mut err);
            assert!(!nfc.is_null() && !u_failure(err));
            let (mut a, mut b) = (OddBuffer([0xaa; 96]), OddBuffer([0xbb; 96]));
            let first = a.put(&[0x65u16, 0, 0xaaaa, 0xaaaa]);
            let second = b.put(&[0x301u16, 0x65, 0x301, 0]);
            assert_eq!(unorm2_append(nfc, first, 1, 1, second, 3, &mut err), 3);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(first.read_unaligned(), 0x65);
            err = 0;
            assert_eq!(unorm2_append(nfc, first, 1, 4, second, 3, &mut err), 3);
            assert_eq!(err, 0);
            assert_eq!(first.read_unaligned(), 0xe9);
            assert_eq!(first.add(1).read_unaligned(), 0x65);
            assert_eq!(first.add(2).read_unaligned(), 0x301);
            first.write_unaligned(0x65);
            assert_eq!(
                unorm2_normalizeSecondAndAppend(nfc, first, 1, 4, second, -1, &mut err),
                2
            );
            assert_eq!(err, 0);
            assert_eq!(first.add(1).read_unaligned(), 0xe9);
            assert_eq!(first.add(2).read_unaligned(), 0);
            assert_eq!(unorm_compare(first, 1, second.add(1), -1, 0, &mut err), 0);
            assert_eq!(
                unorm_compare(first, 1, [0xc9u16].as_ptr(), 1, 0x10000, &mut err),
                0
            );
            assert_eq!(unorm2_append(nfc, first, 2, 4, first, 2, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            let mut long = [0xaaaau16; 74];
            let suffix = [0x65u16, 0x301].repeat(70);
            assert_eq!(
                unorm2_normalizeSecondAndAppend(
                    nfc,
                    long.as_mut_ptr(),
                    0,
                    73,
                    suffix.as_ptr(),
                    140,
                    &mut err,
                ),
                70
            );
            assert_eq!(err, 0);
            assert!(long[..70].iter().all(|&u| u == 0xe9));
            assert_eq!(&long[70..], &[0, 0xaaaa, 0xaaaa, 0xaaaa]);
        }
    }

    #[test]
    fn icu_raw_decomposition_keeps_intermediate_mappings() {
        unsafe {
            let mut err = 0;
            let nfc = unorm2_getNFCInstance(&mut err);
            let mut buf = OddBuffer([0xaa; 96]);
            let dest = buf.put(&[0xaaaau16; 6]);
            assert_eq!(
                unorm2_getRawDecomposition(nfc, 0x01fa, dest, 1, &mut err),
                2
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(dest.read_unaligned(), 0xaaaa);
            err = 0;
            assert_eq!(
                unorm2_getRawDecomposition(nfc, 0x01fa, dest, 3, &mut err),
                2
            );
            assert_eq!(
                (dest.read_unaligned(), dest.add(1).read_unaligned()),
                (0xc5, 0x301)
            );
            assert_eq!(dest.add(2).read_unaligned(), 0);
            assert_eq!(unorm2_getDecomposition(nfc, 0x01fa, dest, 4, &mut err), 3);
            assert_eq!(
                (dest.read_unaligned(), dest.add(1).read_unaligned()),
                (65, 0x30a)
            );
            assert_eq!(unorm2_getRawDecomposition(nfc, 65, dest, 4, &mut err), -1);
            assert_eq!(err, 0);
            assert_eq!(dest.read_unaligned(), 65);
        }
    }

    #[test]
    fn icu_normalization_checks_validate_input_and_stage_only_the_result() {
        unsafe {
            let mut errbuf = OddBuffer([0; 96]);
            let err = errbuf.put(&[0i32]);
            let nfc = unorm2_getNFCInstance(err);
            assert!(!nfc.is_null() && !u_failure(err.read_unaligned()));
            let (mut src, mut dst) = (OddBuffer([0; 96]), OddBuffer([0xaa; 96]));
            let s = src.put(&[0x65u16, 0x301, 0]);
            let d = dst.put(&[0xaaaau16; 4]);
            assert_eq!(unorm2_quickCheck(nfc, s, -1, err), 2); // UNORM_MAYBE
            assert_eq!(unorm2_spanQuickCheckYes(nfc, s, 2, err), 0);
            assert_eq!(unorm2_isNormalized(nfc, s, -1, err), 0);
            assert_eq!(
                unorm2_normalize(nfc, s, -1, std::ptr::null_mut(), 0, err),
                1
            );
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(unorm2_quickCheck(nfc, s, 1, err), 0);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            err.write_unaligned(0);
            assert_eq!(unorm2_normalize(nfc, s, -1, s, 3, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(s.read_unaligned(), 0x65);
            err.write_unaligned(0);
            assert_eq!(unorm2_quickCheck(nfc, s, -2, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            err.write_unaligned(0);
            assert_eq!(unorm2_isNormalized(nfc, std::ptr::null(), 0, err), 1);
            assert_eq!(unorm2_normalize(nfc, s, 2, d, 4, err), 1);
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(d.read_unaligned(), 0xe9);
            assert_eq!(d.add(1).read_unaligned(), 0);
            assert_eq!(d.add(2).read_unaligned(), 0xaaaa);
            assert_eq!(unorm2_isNormalized(nfc, d, -1, err), 1);
            assert_eq!(unorm2_quickCheck(nfc, d, -1, err), 1);
            assert_eq!(unorm2_spanQuickCheckYes(nfc, d, -1, err), 1);
        }
    }

    #[test]
    fn icu_serialized_set_borrows_guest_boundaries_and_spans_bmp_limit() {
        unsafe {
            let mut record = OddBuffer([0xaa; 96]);
            let set = record.0.as_mut_ptr().add(1).cast::<USerializedSet>();
            let mut data = OddBuffer([0; 96]);
            let mut endpoints = OddBuffer([0; 96]);
            let start = endpoints.put(&[-7i32, -7]);
            let end = start.add(1);
            // A..Z, U+FFFF..U+10001, and U+10FFFE..U+10FFFF.
            let words = data.put(&[0x8007u16, 3, 65, 91, 0xffff, 1, 2, 16, 0xfffe]);
            assert_eq!(uset_getSerializedSet(set, words, 9), 1);
            assert_eq!(
                std::ptr::addr_of!((*set).array).read_unaligned(),
                words.add(2)
            );
            assert_eq!(uset_getSerializedRangeCount(set), 3);
            for (i, (lo, hi)) in [(65, 90), (0xffff, 0x10001), (0x10fffe, 0x10ffff)]
                .into_iter()
                .enumerate()
            {
                assert_eq!(uset_getSerializedRange(set, i as i32, start, end), 1);
                assert_eq!((start.read_unaligned(), end.read_unaligned()), (lo, hi));
                assert_eq!(uset_serializedContains(set, lo), 1);
                assert_eq!(uset_serializedContains(set, hi), 1);
                assert_eq!(uset_serializedContains(set, lo - 1), 0);
                assert_eq!(uset_serializedContains(set, hi + 1), 0);
            }
            assert_eq!(uset_getSerializedRange(set, i32::MAX, start, end), 0);
            assert_eq!(
                (start.read_unaligned(), end.read_unaligned()),
                (0x10fffe, 0x10ffff)
            );
            words.add(2).write_unaligned(66);
            assert_eq!(uset_serializedContains(set, 65), 0); // borrowed, not copied
            assert_eq!(uset_getSerializedSet(set, words, 8), 0);
            assert_eq!(uset_getSerializedRangeCount(set), 0);
            assert_eq!(uset_serializedContains(set, 66), 0);
            words.add(1).write_unaligned(4); // dangling high half
            assert_eq!(uset_getSerializedSet(set, words, 9), 0);
            assert_eq!(uset_getSerializedSet(set, std::ptr::null(), 0), 0);
            words.write_unaligned(0);
            assert_eq!(uset_getSerializedSet(set, words, 1), 1);
            assert_eq!(uset_getSerializedRangeCount(set), 0);
            assert_eq!((record.0[0], record.0[33]), (0xaa, 0xaa));
        }
    }

    #[test]
    fn icu_serialized_singletons_use_inline_storage_and_implicit_final_limit() {
        unsafe {
            let mut record = OddBuffer([0xaa; 96]);
            let set = record.0.as_mut_ptr().add(1).cast::<USerializedSet>();
            let mut start = 0;
            let mut end = 0;
            for (cp, bmp, length) in [
                (0, 2, 2),
                (0xfffe, 2, 2),
                (0xffff, 1, 3),
                (0x10000, 0, 4),
                (0x1ffff, 0, 4),
                (0x10ffff, 0, 2),
            ] {
                uset_setSerializedToOne(set, cp);
                let array = std::ptr::addr_of!((*set).array).read_unaligned();
                assert_eq!(array, std::ptr::addr_of!((*set).static_array).cast::<u16>());
                assert_eq!(std::ptr::addr_of!((*set).bmp_length).read_unaligned(), bmp);
                assert_eq!(std::ptr::addr_of!((*set).length).read_unaligned(), length);
                assert_eq!(array.add(4).read_unaligned(), 0xaaaa);
                assert_eq!(uset_getSerializedRangeCount(set), 1);
                assert_eq!(uset_getSerializedRange(set, 0, &mut start, &mut end), 1);
                assert_eq!((start, end), (cp, cp));
                assert_eq!(uset_serializedContains(set, cp - 1), 0);
                assert_eq!(uset_serializedContains(set, cp), 1);
                assert_eq!(uset_serializedContains(set, cp + 1), 0);
            }
            uset_setSerializedToOne(set, -1);
            uset_setSerializedToOne(set, 0x110000);
            assert_eq!(uset_serializedContains(set, 0x10ffff), 1);
        }
    }

    #[test]
    fn icu_bidi_maps_reverse_nested_levels_and_invert_sparse_positions() {
        unsafe {
            let levels = [1u8, 2, 2, 0, 1, 1];
            let (mut a, mut b) = (OddBuffer([0; 96]), OddBuffer([0; 96]));
            let visual = a.put(&[-77i32; 7]);
            let logical = b.put(&[-77i32; 7]);
            ubidi_reorderVisual(levels.as_ptr(), 6, visual);
            ubidi_reorderLogical(levels.as_ptr(), 6, logical);
            for (i, expected) in [1, 2, 0, 3, 5, 4, -77].into_iter().enumerate() {
                assert_eq!(visual.add(i).read_unaligned(), expected);
                if expected >= 0 {
                    assert_eq!(logical.add(expected as usize).read_unaligned(), i as i32);
                }
            }
            assert_eq!(logical.add(6).read_unaligned(), -77);
            ubidi_reorderVisual([1, 127, 2].as_ptr(), 3, visual);
            assert_eq!(visual.read_unaligned(), 1); // invalid levels leave it untouched
            let sparse = a.put(&[0i32, -1, 4, 1]);
            let inverse = b.put(&[-77i32; 6]);
            ubidi_invertMap(sparse, inverse, 4);
            for (i, expected) in [0, 3, -1, -1, 2, -77].into_iter().enumerate() {
                assert_eq!(inverse.add(i).read_unaligned(), expected);
            }
            ubidi_invertMap([-1i32, -1].as_ptr(), inverse, 2);
            assert_eq!(inverse.read_unaligned(), 0);
        }
    }

    #[test]
    fn icu_bidi_reverse_preserves_pairs_marks_and_explicit_nuls() {
        unsafe {
            let (mut a, mut b, mut e) = (
                OddBuffer([0; 96]),
                OddBuffer([0xaa; 96]),
                OddBuffer([0; 96]),
            );
            let s = a.put(&[0x28u16, 0x301, 0x200f, 0xd83d, 0xde3a, 0, 0xd800]);
            let d = b.put(&[0xaaaau16; 9]);
            let err = e.put(&[0i32]);
            let options = 1 | 2 | 8; // keep combining marks, mirror, remove controls
            assert_eq!(
                ubidi_writeReverse(s, 7, std::ptr::null_mut(), 0, options, err),
                6
            );
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            err.write_unaligned(0);
            assert_eq!(ubidi_writeReverse(s, 7, d, 5, options, err), 6);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(d.read_unaligned(), 0xaaaa);
            err.write_unaligned(0);
            assert_eq!(ubidi_writeReverse(s, 7, d, 6, options, err), 6);
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            for (i, expected) in [0xd800, 0, 0xd83d, 0xde3a, 0x29, 0x301, 0xaaaa]
                .into_iter()
                .enumerate()
            {
                assert_eq!(d.add(i).read_unaligned(), expected);
            }
            assert_eq!(ubidi_writeReverse(s, -1, d, 8, options, err), 4);
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(d.add(4).read_unaligned(), 0);
            assert_eq!(ubidi_writeReverse(s, 7, s.add(1), 6, options, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(s.add(1).read_unaligned(), 0x301);
        }
    }

    #[test]
    fn icu_property_aliases_match_loosely_and_preserve_mask_values() {
        unsafe {
            let gc = u_getPropertyEnum(b" G_e-neRaL\tCategory\0".as_ptr().cast());
            assert_eq!(gc, 0x1005);
            assert_eq!(u_getIntPropertyMinValue(gc), 0);
            assert_eq!(u_getIntPropertyMaxValue(gc), 29);
            assert_eq!(u_getIntPropertyMaxValue(57), 1);
            assert_eq!(u_getIntPropertyMaxValue(-1), -1);
            assert_eq!(u_getPropertyEnum(std::ptr::null()), -1);
            assert_eq!(u_getPropertyEnum(b"gc\x85\0".as_ptr().cast()), -1);
            let name = u_getPropertyName(gc, 0);
            assert!(!name.is_null());
            assert_eq!(std::ffi::CStr::from_ptr(name).to_bytes(), b"gc");
            assert!(u_getPropertyName(gc, -1).is_null());
            assert_eq!(
                u_getPropertyValueEnum(gc, b"Uppercase Letter\0".as_ptr().cast()),
                1
            );
            assert_eq!(u_getPropertyValueEnum(gc, b"Letter\0".as_ptr().cast()), -1);
            let gcm = u_getPropertyEnum(b"gcm\0".as_ptr().cast());
            let letters = u_getPropertyValueEnum(gcm, b"Letter\0".as_ptr().cast());
            assert_eq!(letters, 0x3e);
            let name = u_getPropertyValueName(gcm, letters, 0);
            assert!(!name.is_null());
            assert_eq!(std::ffi::CStr::from_ptr(name).to_bytes(), b"L");
            assert!(u_getPropertyValueName(gc, -1, 0).is_null());
        }
    }

    unsafe extern "win64" fn icu_test_property_filter(
        context: *const c_void,
        category: u32,
    ) -> u32 {
        let mask = context.cast::<u32>().read_unaligned();
        // Re-enter the map API to check that enumeration holds no locks.
        let mut err = 0;
        let gc = u_getIntPropertyMap(0x1005, &mut err);
        if err != 0 || ucpmap_get(gc, 65) != 1 {
            return u32::MAX;
        }
        mask | (category & 0x1f)
    }

    #[test]
    fn icu_integer_maps_filter_values_and_override_surrogate_ranges() {
        unsafe {
            let mut buf = OddBuffer([0; 96]);
            let data = buf.put(&[0u32, 0x8000_0000, 0xaaaa_aaaa]);
            let err = data.cast::<i32>();
            let output = data.add(2);
            let map = u_getIntPropertyMap(0x1005, err);
            assert!(!map.is_null());
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(ucpmap_get(map, 65), 1);
            assert_eq!(ucpmap_get(map, 0x301), 6);
            let callback = icu_test_property_filter as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let context = data.add(1).cast();
            assert_eq!(
                ucpmap_getRange(map, 65, 0, 0, callback, context, output),
                90
            );
            assert_eq!(output.read_unaligned(), 0x8000_0001);
            assert_eq!(
                ucpmap_getRange(map, 0xd800, 1, 37, callback, context, output),
                0xdbff
            );
            assert_eq!(output.read_unaligned(), 37); // override bypasses the filter
            assert_eq!(
                ucpmap_getRange(map, 0xd800, 2, 41, 0, context, output),
                0xdfff
            );
            assert_eq!(output.read_unaligned(), 41);
            assert_eq!(ucpmap_getRange(map, -1, 0, 0, 0, context, output), -1);
            assert_eq!(output.read_unaligned(), 41);
            assert_eq!(ucpmap_getRange(context, 65, 0, 0, 0, context, output), -1);
            assert!(u_getIntPropertyMap(57, err).is_null()); // a binary property
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert!(u_getIntPropertyMap(0x1005, err).is_null());
        }
    }

    #[test]
    fn icu_unicode_set_algebra_combines_adjacent_ranges_strings_and_aliases() {
        unsafe {
            let a = uset_open(65, 67);
            let b = uset_open(67, 69);
            let mut odd = OddBuffer([0; 96]);
            let token = odd.put(&[65u16, 66, 0]);
            uset_addString(a, token, -1);
            assert_eq!(uset_size(a), 4);
            assert_eq!(uset_containsString(a, token, 2), 1);
            assert_eq!(uset_containsSome(a, b), 1);
            assert_eq!(uset_containsAll(a, b), 0);
            let both = uset_clone(a);
            uset_addAll(both, b);
            assert_eq!(uset_getRangeCount(both), 1);
            assert_eq!(uset_getItemCount(both), 2);
            assert_eq!(uset_containsRange(both, 65, 69), 1);
            assert_eq!(uset_containsAll(both, a), 1);
            assert_eq!(uset_containsAll(both, b), 1);
            uset_removeRange(both, 66, 68);
            assert_eq!(uset_getRangeCount(both), 2);
            assert_eq!(uset_charAt(both, 1), 69);
            assert_eq!(uset_charAt(both, 2), -1);
            assert_eq!(uset_indexOf(both, 69), 1);
            assert_eq!(uset_indexOf(both, 67), -1);
            uset_addRange(both, 66, 68);
            uset_retainAll(both, b);
            assert_eq!(uset_equals(both, b), 1);
            uset_complementAll(both, a);
            assert_eq!(uset_contains(both, 67), 0);
            assert_eq!(uset_getRangeCount(both), 2);
            assert_eq!(uset_hasStrings(both), 1);
            uset_removeAll(both, b);
            assert_eq!(uset_containsNone(both, b), 1);
            uset_removeAllStrings(both);
            uset_compact(both);
            assert_eq!(uset_size(both), 2);
            uset_addAll(both, both);
            assert_eq!(uset_size(both), 2);
            uset_complementAll(both, both);
            assert_eq!(uset_isEmpty(both), 1);
            uset_complement(both);
            assert_eq!(uset_size(both), 0x110000);
            uset_retain(both, 0xffff, 0x10001);
            assert_eq!(uset_size(both), 3);
            uset_remove(both, 0x10000);
            assert_eq!(uset_size(both), 2);
            uset_add(both, 0x10000);
            uset_complementRange(both, 0x10000, 0x10002);
            assert_eq!(uset_charAt(both, 1), 0x10002);
            uset_close(a);
            uset_close(b);
            uset_close(both);
        }
    }

    #[test]
    fn icu_set_code_point_mutations_deduplicate_and_leave_real_strings_separate() {
        unsafe {
            let set = uset_openEmpty();
            let mut odd = OddBuffer([0; 96]);
            let text = odd.put(&[65u16, 65, 0xd83d, 0xde3a, 0, 0xd800]);
            uset_addAllCodePoints(set, text, 6);
            assert_eq!(uset_size(set), 4);
            assert_eq!(uset_containsAllCodePoints(set, text, 6), 1);
            assert_eq!(uset_containsString(set, text, 6), 0);
            assert_eq!(uset_containsString(set, text.add(2), 2), 1);
            uset_complementAllCodePoints(set, text, 2);
            assert_eq!(uset_contains(set, 65), 0);
            uset_addString(set, text, 6);
            assert_eq!(uset_containsString(set, text, 6), 1);
            uset_removeString(set, text, 6);
            assert_eq!(uset_hasStrings(set), 0);
            uset_complementString(set, text, 6);
            uset_retainString(set, text, 6);
            assert_eq!(uset_size(set), 1);
            assert_eq!(uset_hasStrings(set), 1);
            uset_addAllCodePoints(set, text, 6);
            uset_retainAllCodePoints(set, text, 4);
            assert_eq!(uset_hasStrings(set), 0);
            assert_eq!(uset_size(set), 2);
            uset_removeAllCodePoints(set, text, 4);
            assert_eq!(uset_isEmpty(set), 1);
            uset_addString(set, text, 0); // distinct empty string item
            assert_eq!(uset_getItemCount(set), 1);
            assert_eq!(uset_getRangeCount(set), 0);
            assert_eq!(uset_containsString(set, text, 0), 1);
            uset_close(set);
        }
    }

    #[test]
    fn icu_unicode_set_items_and_serialization_preserve_odd_outputs_on_overflow() {
        unsafe {
            let set = uset_open(0xffff, 0x10001);
            uset_add(set, 0x10ffff);
            uset_addString(set, [65u16, 66].as_ptr(), 2);
            let (mut out, mut words) = (OddBuffer([0; 96]), OddBuffer([0xaa; 96]));
            let err = out.put(&[0i32, -7, -7]);
            let (start, end) = (err.add(1), err.add(2));
            let data = words.put(&[0xaaaau16; 12]);
            assert_eq!(uset_getItem(set, 0, start, end, data, 10, err), 0);
            assert_eq!(
                (start.read_unaligned(), end.read_unaligned()),
                (0xffff, 0x10001)
            );
            assert_eq!(data.read_unaligned(), 0xaaaa);
            assert_eq!(uset_getItem(set, 2, start, end, data, 1, err), 2);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(data.read_unaligned(), 0xaaaa);
            err.write_unaligned(0);
            assert_eq!(uset_getItem(set, 2, start, end, data, 2, err), 2);
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(
                (data.read_unaligned(), data.add(1).read_unaligned()),
                (65, 66)
            );
            assert_eq!(data.add(2).read_unaligned(), 0xaaaa);
            err.write_unaligned(0);
            assert_eq!(uset_getItem(set, 3, start, end, data, 4, err), -1);
            assert_eq!(err.read_unaligned(), U_INDEX_OUTOFBOUNDS_ERROR);
            err.write_unaligned(0);
            assert_eq!(uset_serialize(set, data, 6, err), 7);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(data.read_unaligned(), 65);
            err.write_unaligned(0);
            assert_eq!(uset_serialize(set, data, 7, err), 7);
            assert_eq!(err.read_unaligned(), 0);
            for (i, expected) in [0x8005, 1, 0xffff, 1, 2, 16, 0xffff, 0xaaaa]
                .into_iter()
                .enumerate()
            {
                assert_eq!(data.add(i).read_unaligned(), expected);
            }
            let mut parsed = std::mem::MaybeUninit::<USerializedSet>::uninit();
            assert_eq!(uset_getSerializedSet(parsed.as_mut_ptr(), data, 7), 1);
            assert_eq!(uset_getSerializedRangeCount(parsed.as_ptr()), 2);
            assert_eq!(uset_serializedContains(parsed.as_ptr(), 0x10002), 0);
            assert_eq!(uset_serializedContains(parsed.as_ptr(), 0x10ffff), 1);

            // 16,384 disjoint BMP singletons require 32,768 boundary words.
            // The high bit of the serialized length is a format flag.
            uset_clear(set);
            let points: Vec<u16> = (0..0x8000u16).step_by(2).collect();
            uset_addAllCodePoints(set, points.as_ptr(), points.len() as i32);
            assert_eq!(uset_getRangeCount(set), 0x4000);
            assert_eq!(uset_serialize(set, data, 7, err), 0);
            assert_eq!(err.read_unaligned(), U_INDEX_OUTOFBOUNDS_ERROR);
            assert_eq!(data.read_unaligned(), 0x8005);
            uset_close(set);
        }
    }

    #[test]
    fn icu_unicode_set_spans_distinguish_greedy_and_complete_segmentations() {
        unsafe {
            let set = uset_open(65, 65);
            uset_addString(set, [65u16, 66].as_ptr(), 2);
            uset_addString(set, [66u16, 67].as_ptr(), 2);
            let mut odd = OddBuffer([0; 96]);
            let abc = odd.put(&[65u16, 66, 67, 0]);
            assert_eq!(uset_span(set, abc, -1, 1), 3); // A + BC
            assert_eq!(uset_span(set, abc, -1, 2), 2); // AB, then stop
            assert_eq!(uset_containsAllCodePoints(set, abc, 3), 1);
            assert_eq!(uset_spanBack(set, abc, 3, 1), 0);
            uset_remove(set, 65);
            uset_add(set, 67);
            assert_eq!(uset_spanBack(set, abc, 3, 2), 1);
            assert_eq!(uset_spanBack(set, abc, 3, 1), 0);
            uset_add(set, 0x1f63a);
            let text = b"!\xf0\x9f\x98\xbaABC\0";
            let p = text.as_ptr().cast::<c_char>();
            assert_eq!(uset_spanUTF8(set, p, -1, 0), 1);
            assert_eq!(uset_spanUTF8(set, p.add(1), -1, 1), 7);
            assert_eq!(uset_spanBackUTF8(set, p, -1, 1), 1);
            uset_add(set, 0xfffd);
            let malformed = [0xe1u8, 0x80, 33];
            assert_eq!(uset_spanUTF8(set, malformed.as_ptr().cast(), 3, 1), 2);
            uset_close(set);
        }
    }

    #[test]
    fn icu_text_inputs_reject_guard_pages_and_overflow_before_copying_or_calling_icu() {
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let base = libc::mmap(
                std::ptr::null_mut(),
                2 * page,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(base, libc::MAP_FAILED);
            let guard = base.cast::<u8>().add(page);
            assert_eq!(libc::mprotect(guard.cast(), page, libc::PROT_NONE), 0);
            let set = uset_open(65, 65);
            let last = guard.sub(1);
            last.write(65);
            assert_eq!(uset_spanUTF8(set, last.cast(), 1, 1), 1);
            assert_eq!(uset_spanUTF8(set, last.cast(), 2, 1), 0);
            assert_eq!(uset_spanBackUTF8(set, last.cast(), i32::MAX, 1), 0);
            assert_eq!(uset_spanUTF8(set, last.cast(), -1, 1), 0);
            let odd = guard.sub(3).cast::<u16>();
            odd.write_unaligned(65);
            assert_eq!(checked_wide_input(odd, 1), Ok(vec![65]));
            for count in [-1, 2, i32::MAX] {
                assert_eq!(
                    checked_wide_input(odd, count),
                    Err(U_ILLEGAL_ARGUMENT_ERROR)
                );
                assert_eq!(uset_span(set, odd, count, 1), 0);
            }
            let mut err = 0;
            let nfc = unorm2_getNFCInstance(&mut err);
            let mut dest = [0xaaaau16; 4];
            assert_eq!(
                unorm2_normalize(nfc, odd, 2, dest.as_mut_ptr(), 4, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(dest, [0xaaaa; 4]);
            err = 0;
            assert_eq!(
                unorm2_normalize(nfc, [65u16].as_ptr(), 1, odd, 2, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(odd.read_unaligned(), 65);
            err = 0;
            let mut output_len = -7;
            assert!(u_strFromUTF8(
                dest.as_mut_ptr(),
                4,
                &mut output_len,
                last.cast(),
                2,
                &mut err,
            )
            .is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(output_len, -7);
            let mut provider = std::mem::MaybeUninit::<UCharIterator>::uninit();
            uiter_setString(provider.as_mut_ptr(), odd, 2);
            assert_eq!(uiter_next32(provider.as_mut_ptr()), -1);
            assert_eq!(u_stringHasBinaryProperty(odd, 2, 0), 0);
            let allocation = crate::heap::alloc(2, false).cast::<u16>();
            assert!(!allocation.is_null());
            allocation.write_unaligned(65);
            assert_eq!(checked_wide_input(allocation, 1), Ok(vec![65]));
            assert_eq!(
                checked_wide_input(allocation, 2),
                Err(U_ILLEGAL_ARGUMENT_ERROR)
            );
            assert_eq!(
                checked_wide_input(allocation, -1),
                Err(U_ILLEGAL_ARGUMENT_ERROR)
            );
            assert!(crate::heap::free(allocation.cast()));
            let bad = (usize::MAX - 1) as *const u16;
            assert_eq!(checked_wide_input(bad, 2), Err(U_ILLEGAL_ARGUMENT_ERROR));
            assert_eq!(uset_spanUTF8(set, bad.cast(), 3, 1), 0);
            assert!(!text_span(odd, usize::MAX, false));
            // A NUL terminating in the very last readable byte is valid.
            let tail = guard.sub(4).cast::<u16>();
            tail.write_unaligned(65);
            tail.add(1).write_unaligned(0);
            assert_eq!(checked_wide_input(tail, -1), Ok(vec![65]));
            assert_eq!(uset_spanUTF8(set, tail.cast(), -1, 1), 1);
            uset_close(set);
            assert_eq!(libc::munmap(base, 2 * page), 0);
        }
    }

    #[test]
    fn icu_pattern_sets_parse_format_freeze_and_retain_partial_error_information() {
        unsafe {
            let (mut a, mut b, mut c) = (
                OddBuffer([0; 96]),
                OddBuffer([0xaa; 96]),
                OddBuffer([0; 96]),
            );
            let pattern: Vec<u16> = "[a-z{XY}]".encode_utf16().chain([0]).collect();
            let src = a.put(&pattern);
            let out = b.put(&[0xaaaau16; 32]);
            let err = c.put(&[0i32]);
            assert_eq!(uset_resemblesPattern(src, -1, 0), 1);
            assert_eq!(uset_resemblesPattern(src, 1, 0), 0);
            assert_eq!(uset_resemblesPattern(src, -1, -1), 0);
            let set = uset_openPattern(src, -1, err);
            assert!(!set.is_null());
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(uset_size(set), 27);
            assert_eq!(uset_contains(set, 65), 0);
            assert_eq!(uset_toPattern(set, out, 4, 0, err), 9);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(out.read_unaligned(), 0xaaaa);
            err.write_unaligned(0);
            assert_eq!(uset_toPattern(set, out, 32, 0, err), 9);
            for (i, &unit) in pattern.iter().enumerate() {
                assert_eq!(out.add(i).read_unaligned(), unit);
            }
            let folded = uset_openPatternOptions(src, 9, 2, err);
            assert!(!folded.is_null());
            assert_eq!(uset_contains(folded, 65), 1);
            uset_closeOver(set, 2);
            assert_eq!(uset_equals(set, folded), 1);
            uset_freeze(set);
            let frozen = uset_clone(set);
            let thawed = uset_cloneAsThawed(set);
            assert_eq!(uset_isFrozen(frozen), 1);
            assert_eq!(uset_isFrozen(thawed), 0);
            uset_clear(frozen);
            assert_eq!(uset_equals(frozen, set), 1);
            assert_eq!(uset_applyPattern(frozen, src, 9, 0, err), 0);
            assert_eq!(err.read_unaligned(), U_NO_WRITE_PERMISSION);
            err.write_unaligned(0);
            let malformed = a.put(&[91u16, 97, 98, 125, 0]);
            assert_eq!(uset_applyPattern(thawed, malformed, -1, 0, err), 4);
            assert!(u_failure(err.read_unaligned()));
            assert_eq!(uset_size(thawed), 2);
            err.write_unaligned(0);
            assert!(uset_openPattern(malformed, -1, err).is_null());
            assert!(u_failure(err.read_unaligned()));
            err.write_unaligned(0);
            let trailing = a.put(&[91u16, 65, 93, 88, 0]);
            assert_eq!(uset_applyPattern(thawed, trailing, -1, 0, err), 3);
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(uset_size(thawed), 1);
            uset_close(set);
            uset_close(folded);
            uset_close(frozen);
            uset_close(thawed);
        }
    }

    #[test]
    fn icu_property_sets_snapshot_ranges_and_strings_without_lending_mutable_host_data() {
        unsafe {
            let mut err = 0;
            let alpha = u_getBinaryPropertySet(0, &mut err);
            assert!(!alpha.is_null());
            assert_eq!(uset_isFrozen(alpha), 1);
            assert_eq!(uset_contains(alpha, 65), 1);
            assert_eq!(uset_contains(alpha, 48), 0);
            assert_eq!(alpha, u_getBinaryPropertySet(0, &mut err));
            let flags = u_getBinaryPropertySet(68, &mut err);
            assert!(!flags.is_null());
            assert_eq!(uset_hasStrings(flags), 1);
            let flag = [0xd83cu16, 0xddfa, 0xd83c, 0xddf8];
            assert_eq!(uset_containsString(flags, flag.as_ptr(), 4), 1);
            assert_eq!(uset_containsString(flags, flag.as_ptr(), 2), 0);
            let set = uset_cloneAsThawed(alpha);
            uset_applyIntPropertyValue(set, 0x1005, 1, &mut err); // Uppercase letters
            assert_eq!(err, 0);
            assert_eq!(uset_contains(set, 65), 1);
            assert_eq!(uset_contains(set, 97), 0);
            let mut buf = OddBuffer([0; 96]);
            let prop = buf.put(&[103u16, 99, 0, 78, 100, 0]); // gc = Nd
            uset_applyPropertyAlias(set, prop, -1, prop.add(3), 2, &mut err);
            assert_eq!(err, 0);
            assert_eq!(uset_contains(set, 48), 1);
            assert_eq!(uset_contains(set, 65), 0);
            uset_applyIntPropertyValue(set, -1, 0, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(uset_contains(set, 48), 1);
            err = 0;
            assert!(u_getBinaryPropertySet(0x1005, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            uset_close(set);
        }
    }

    #[test]
    fn icu_case_utf8_and_char_props() {
        unsafe {
            let src = to_wide_z("Straße abc");
            let mut dst = [0u16; 32];
            let mut err = U_ZERO_ERROR;
            let n = u_strToUpper(
                dst.as_mut_ptr(),
                dst.len() as i32,
                src.as_ptr(),
                -1,
                b"de_DE\0".as_ptr() as *const c_char,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(String::from_utf16_lossy(&dst[..n as usize]), "STRASSE ABC");

            let mut low = [0u16; 32];
            let n2 = u_strToLower(
                low.as_mut_ptr(),
                low.len() as i32,
                dst.as_ptr(),
                n,
                b"en_US\0".as_ptr() as *const c_char,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(String::from_utf16_lossy(&low[..n2 as usize]), "strasse abc");

            // UTF-16 <-> UTF-8 roundtrip including emoji surrogate pair
            let wide = to_wide_z("Hello 🌍!");
            let mut utf8 = [0u8; 32];
            let mut utf8_len = 0i32;
            u_strToUTF8(
                utf8.as_mut_ptr() as *mut c_char,
                utf8.len() as i32,
                &mut utf8_len,
                wide.as_ptr(),
                -1,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(std::str::from_utf8(&utf8[..utf8_len as usize]).unwrap(), "Hello 🌍!");

            let mut back = [0u16; 32];
            let mut back_len = 0i32;
            u_strFromUTF8(
                back.as_mut_ptr(),
                back.len() as i32,
                &mut back_len,
                utf8.as_ptr() as *const c_char,
                utf8_len,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(String::from_utf16_lossy(&back[..back_len as usize]), "Hello 🌍!");

            // Character classification & numeric value bridge
            assert_eq!(u_isalpha('A' as i32), 1);
            assert_eq!(u_isdigit('7' as i32), 1);
            assert_eq!(u_isspace(' ' as i32), 1);
            assert_eq!(u_tolower('Z' as i32), 'z' as i32);
            assert_eq!(u_toupper('a' as i32), 'A' as i32);
            assert!((u_get_numeric_value_impl('9' as i32) - 9.0).abs() < 1e-12);
            assert_eq!(CStr::from_ptr(u_errorName(U_ZERO_ERROR)).to_str().unwrap(), "U_ZERO_ERROR");
        }
    }

    #[test]
    fn icu_locale_converter_collator_norm_break_format_idna() {
        unsafe {
            let mut err = U_ZERO_ERROR;

            // Locale parsing
            let mut lang = [0u8; 16];
            let mut country = [0u8; 16];
            let l_n = uloc_getLanguage(
                b"en-US\0".as_ptr() as *const c_char,
                lang.as_mut_ptr() as *mut c_char,
                16,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(&lang[..l_n as usize], b"en");
            let c_n = uloc_getCountry(
                b"en-US\0".as_ptr() as *const c_char,
                country.as_mut_ptr() as *mut c_char,
                16,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(&country[..c_n as usize], b"US");

            // Converter
            let cnv = ucnv_open(b"UTF-8\0".as_ptr() as *const c_char, &mut err);
            assert_eq!(err, U_ZERO_ERROR);
            assert!(!cnv.is_null());
            let mut u16_buf = [0u16; 16];
            let n = ucnv_toUChars(
                cnv,
                u16_buf.as_mut_ptr(),
                16,
                b"caf\xC3\xA9".as_ptr() as *const c_char,
                5,
                &mut err,
            );
            assert_eq!(err, U_ZERO_ERROR);
            assert_eq!(String::from_utf16_lossy(&u16_buf[..n as usize]), "café");
            ucnv_close(cnv);

            // Collator (en_US inherits root collation, returning U_USING_DEFAULT_WARNING <= 0)
            let coll = ucol_open(b"en_US\0".as_ptr() as *const c_char, &mut err);
            assert!(!u_failure(err), "ucol_open failed with {err}");
            err = U_ZERO_ERROR;
            assert!(!coll.is_null());
            let a = to_wide_z("apple");
            let b = to_wide_z("banana");
            assert!(ucol_strcoll(coll, a.as_ptr(), -1, b.as_ptr(), -1) < 0);
            ucol_close(coll);

            // Normalization NFC (e + U+0301 -> U+00E9)
            let nfc = unorm2_getNFCInstance(&mut err);
            assert!(!u_failure(err), "unorm2_getNFCInstance failed with {err}");
            err = U_ZERO_ERROR;
            assert!(!nfc.is_null());
            let decomposed: [u16; 2] = [0x0065, 0x0301];
            let mut composed = [0u16; 8];
            let nc = unorm2_normalize(
                nfc,
                decomposed.as_ptr(),
                2,
                composed.as_mut_ptr(),
                8,
                &mut err,
            );
            assert!(!u_failure(err), "unorm2_normalize failed with {err}");
            err = U_ZERO_ERROR;
            assert_eq!(nc, 1);
            assert_eq!(composed[0], 0x00E9);

            // Break iterator (word)
            let sample = to_wide_z("hello world");
            let bi = ubrk_open(
                1, // UBRK_WORD
                b"en_US\0".as_ptr() as *const c_char,
                sample.as_ptr(),
                (sample.len() - 1) as i32,
                &mut err,
            );
            assert!(!u_failure(err), "ubrk_open failed with {err}");
            err = U_ZERO_ERROR;
            assert!(!bi.is_null());
            assert_eq!(ubrk_first(bi), 0);
            assert_eq!(ubrk_next(bi), 5);
            ubrk_close(bi);

            // Number formatter + f64 bridge
            let num = unum_open(
                1, // UNUM_DECIMAL
                std::ptr::null(),
                0,
                b"en_US\0".as_ptr() as *const c_char,
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err), "unum_open failed with {err}");
            err = U_ZERO_ERROR;
            assert!(!num.is_null());
            let mut fbuf = [0u16; 32];
            let fn_len = unum_format_double_impl(
                num,
                1234.5,
                fbuf.as_mut_ptr(),
                32,
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err), "unum_formatDouble failed with {err}");
            err = U_ZERO_ERROR;
            assert_eq!(String::from_utf16_lossy(&fbuf[..fn_len as usize]), "1,234.5");
            let parsed = unum_parse_double_impl(
                num,
                fbuf.as_ptr(),
                fn_len,
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err), "unum_parseDouble failed with {err}");
            err = U_ZERO_ERROR;
            assert!((parsed - 1234.5).abs() < 1e-9);
            unum_close(num);

            // Calendar + Date format
            assert!(ucal_get_now_impl() > 1_000_000_000_000.0);
            let cal = ucal_open(
                std::ptr::null(),
                0,
                b"en_US\0".as_ptr() as *const c_char,
                1, // UCAL_GREGORIAN
                &mut err,
            );
            assert!(!u_failure(err), "ucal_open failed with {err}");
            err = U_ZERO_ERROR;
            ucal_setDateTime(cal, 2025, 0, 15, 12, 30, 0, &mut err);
            assert!(!u_failure(err), "ucal_setDateTime failed with {err}");
            err = U_ZERO_ERROR;
            assert_eq!(ucal_get(cal, 1, &mut err), 2025); // UCAL_YEAR
            assert!(!u_failure(err), "ucal_get failed with {err}");
            err = U_ZERO_ERROR;
            ucal_close(cal);

            // IDNA UTS #46
            let idna = uidna_openUTS46(0, &mut err);
            assert!(!u_failure(err), "uidna_openUTS46 failed with {err}");
            err = U_ZERO_ERROR;
            let mut info = UIDNAInfo {
                size: std::mem::size_of::<UIDNAInfo>() as i16,
                ..Default::default()
            };
            let mut ascii_dom = [0u8; 64];
            let dn = uidna_nameToASCII_UTF8(
                idna,
                "münchen.de".as_ptr() as *const c_char,
                "münchen.de".len() as i32,
                ascii_dom.as_mut_ptr() as *mut c_char,
                64,
                &mut info,
                &mut err,
            );
            assert!(!u_failure(err), "uidna_nameToASCII_UTF8 failed with {err}");
            assert_eq!(&ascii_dom[..dn as usize], b"xn--mnchen-3ya.de");
            uidna_close(idna);
        }
    }

    #[test]
    fn exports_present_in_icu_table() {
        for sym in [
            "u_charFromName",
            "u_enumCharNames",
            "u_enumCharTypes",
            "u_getBidiPairedBracket",
            "u_getBinaryPropertySet",
            "u_getDataVersion",
            "u_getFC_NFKC_Closure",
            "u_getIntPropertyMap",
            "u_getIntPropertyMaxValue",
            "u_getIntPropertyMinValue",
            "u_getPropertyEnum",
            "u_getPropertyName",
            "u_getPropertyValueEnum",
            "u_getPropertyValueName",
            "u_isJavaIDPart",
            "u_isJavaIDStart",
            "u_isJavaSpaceChar",
            "u_memchr32",
            "u_memrchr32",
            "u_shapeArabic",
            "u_strCompareIter",
            "u_strFromJavaModifiedUTF8WithSub",
            "u_strFromUTF32WithSub",
            "u_strHasMoreChar32Than",
            "u_strToJavaModifiedUTF8",
            "u_strToUTF32WithSub",
            "u_strchr32",
            "u_strcmpCodePointOrder",
            "u_strcspn",
            "u_stringHasBinaryProperty",
            "u_strncmpCodePointOrder",
            "u_strpbrk",
            "u_strrchr32",
            "u_strspn",
            "u_strtok_r",
            "u_unescape",
            "u_unescapeAt",
            "u_versionFromString",
            "u_versionFromUString",
            "u_versionToString",
            "ubidi_invertMap",
            "ubidi_reorderLogical",
            "ubidi_reorderVisual",
            "ubidi_writeReverse",
            "ublock_getCode",
            "ucpmap_get",
            "ucpmap_getRange",
            "uiter_current32",
            "uiter_getState",
            "uiter_next32",
            "uiter_previous32",
            "uiter_setState",
            "uiter_setString",
            "uiter_setUTF16BE",
            "uiter_setUTF8",
            "unorm2_append",
            "unorm2_getRawDecomposition",
            "unorm2_normalizeSecondAndAppend",
            "unorm_compare",
            "uset_add",
            "uset_addAll",
            "uset_addAllCodePoints",
            "uset_addRange",
            "uset_addString",
            "uset_applyIntPropertyValue",
            "uset_applyPattern",
            "uset_applyPropertyAlias",
            "uset_charAt",
            "uset_clear",
            "uset_clone",
            "uset_cloneAsThawed",
            "uset_close",
            "uset_closeOver",
            "uset_compact",
            "uset_complement",
            "uset_complementAll",
            "uset_complementAllCodePoints",
            "uset_complementRange",
            "uset_complementString",
            "uset_contains",
            "uset_containsAll",
            "uset_containsAllCodePoints",
            "uset_containsNone",
            "uset_containsRange",
            "uset_containsSome",
            "uset_containsString",
            "uset_equals",
            "uset_freeze",
            "uset_getItem",
            "uset_getItemCount",
            "uset_getRangeCount",
            "uset_getSerializedRange",
            "uset_getSerializedRangeCount",
            "uset_getSerializedSet",
            "uset_hasStrings",
            "uset_indexOf",
            "uset_isEmpty",
            "uset_isFrozen",
            "uset_open",
            "uset_openEmpty",
            "uset_openPattern",
            "uset_openPatternOptions",
            "uset_remove",
            "uset_removeAll",
            "uset_removeAllCodePoints",
            "uset_removeAllStrings",
            "uset_removeRange",
            "uset_removeString",
            "uset_resemblesPattern",
            "uset_retain",
            "uset_retainAll",
            "uset_retainAllCodePoints",
            "uset_retainString",
            "uset_serialize",
            "uset_serializedContains",
            "uset_set",
            "uset_setSerializedToOne",
            "uset_size",
            "uset_span",
            "uset_spanBack",
            "uset_spanBackUTF8",
            "uset_spanUTF8",
            "uset_toPattern",
            "utf8_appendCharSafeBody",
            "utf8_back1SafeBody",
            "utf8_nextCharSafeBody",
            "utf8_prevCharSafeBody",
            "u_strToUpper",
            "u_strToLower",
            "u_strFoldCase",
            "u_strToUTF8",
            "u_strFromUTF8",
            "u_strlen",
            "u_strcpy",
            "u_strcmp",
            "u_strcasecmp",
            "u_isalpha",
            "u_isdigit",
            "u_isspace",
            "u_islower",
            "u_isupper",
            "u_tolower",
            "u_toupper",
            "u_charType",
            "u_errorName",
            "u_getVersion",
            "u_getNumericValue",
            "uloc_getDefault",
            "uloc_getName",
            "uloc_getLanguage",
            "uloc_getCountry",
            "uloc_canonicalize",
            "ucnv_open",
            "ucnv_close",
            "ucnv_toUChars",
            "ucnv_fromUChars",
            "ucnv_getDefaultName",
            "ucol_open",
            "ucol_close",
            "ucol_strcoll",
            "unorm2_getNFCInstance",
            "unorm2_getNFDInstance",
            "unorm2_normalize",
            "ubrk_open",
            "ubrk_close",
            "ubrk_first",
            "ubrk_next",
            "udat_open",
            "udat_format",
            "udat_parse",
            "unum_open",
            "unum_formatDouble",
            "unum_parseDouble",
            "ucal_open",
            "ucal_getNow",
            "ucal_getMillis",
            "ucal_setMillis",
            "uidna_openUTS46",
            "uidna_nameToASCII",
        ] {
            assert!(
                crate::lookup("icu.dll", sym).is_some(),
                "missing icu.dll!{sym}"
            );
        }
    }

    #[test]
    fn icu_calendar_round_trip_uses_full_width_dates_and_odd_status() {
        unsafe {
            let mut status = OddBuffer([0xa5; 96]);
            let err = status.put(&[0i32]);
            let mut zone = OddBuffer([0xa5; 96]);
            let cal = ucal_open(zone.put(&to_wide_z("UTC")), -1, c"en_US".as_ptr(), 1, err);
            assert!(!cal.is_null() && !u_failure(err.read_unaligned()));
            assert!(!ucal_getTZDataVersion(err).is_null());
            ucal_clear(cal);
            assert_eq!(ucal_isSet(cal, 1), 0);
            ucal_setDateTime(cal, 1970, 0, 1, 0, 0, 0, err);
            assert_eq!(ucal_get_millis_impl(cal, err), 0.0);
            ucal_set(cal, 14, 125);
            assert_eq!(ucal_isSet(cal, 14), 1);
            assert_eq!(ucal_get_millis_impl(cal, err), 125.0);
            ucal_clearField(cal, 14);
            assert_eq!(ucal_isSet(cal, 14), 0);
            ucal_set_millis_impl(cal, 125.0, err);
            ucal_roll(cal, 5, 31, err);
            assert_eq!(ucal_get(cal, 5, err), 1);
            ucal_add(cal, 2, 1, err);
            assert_eq!(ucal_get(cal, 2, err), 1);
            let day = 86_400_000.0;
            let target = day * 34.0 + 125.0;
            #[cfg(target_arch = "aarch64")]
            let delta = ucal_get_field_difference_impl::bridge(
                cal as u64, 0, 5, err as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17.0, target, 19.0,
                20.0,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let delta = ucal_get_field_difference_impl(cal, target, 5, err);
            assert_eq!(delta, 3);
            assert_eq!(ucal_get_millis_impl(cal, err), target);
            assert_eq!(ucal_is_weekend_impl(cal, day * 2.0, err), 1);
            assert_eq!(ucal_inDaylightTime(cal, err), 0);
            ucal_setAttribute(cal, 1, 2);
            assert_eq!(ucal_getAttribute(cal, 1), 2);
            assert_eq!(ucal_getAttribute(cal, 99), -1);
            let copy = ucal_clone(cal, err);
            assert!(!copy.is_null());
            let before = ucal_get_gregorian_change_impl(cal, err);
            ucal_set_gregorian_change_impl(copy, 0.0, err);
            assert_eq!(ucal_get_gregorian_change_impl(copy, err), 0.0);
            assert_eq!(ucal_get_gregorian_change_impl(cal, err), before);
            ucal_setDate(copy, 2000, 1, 29, err);
            assert_eq!(ucal_get(copy, 1, err), 2000);
            assert_eq!(ucal_get(cal, 1, err), 1970);
            assert!(!u_failure(err.read_unaligned()));
            ucal_close(copy);
            ucal_close(cal);
            assert_eq!(ucal_get(cal, 1, err), -1);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(status.0[0], 0xa5);
            assert_eq!(status.0[5], 0xa5);
        }
    }

    #[test]
    fn icu_date_pattern_format_parse_and_symbol_ranges_are_unaligned() {
        unsafe {
            let mut status = OddBuffer([0xa5; 96]);
            let err = status.put(&[0i32]);
            let mut pattern = OddBuffer([0xa5; 96]);
            let mut zone = OddBuffer([0xa5; 96]);
            let fmt = udat_open(
                -2,
                -2,
                c"en_US".as_ptr(),
                zone.put(&to_wide_z("UTC")),
                3,
                pattern.put(&to_wide_z("yyyy-MM-dd")),
                10,
                err,
            );
            assert!(!fmt.is_null() && !u_failure(err.read_unaligned()));
            let mut out = OddBuffer([0xa5; 96]);
            let dest = out.put(&[0u16]);
            let mut pos = OddBuffer([0xa5; 96]);
            let field = pos.put(&[1i32]).cast::<UFieldPosition>();
            let n = udat_format_impl(fmt, 0.0, dest, 32, field, err);
            assert_eq!(n, 10);
            assert_eq!(read_u16_aligned(dest, n + 1), to_wide_z("1970-01-01"));
            let field = field.read_unaligned();
            assert_eq!((field.begin_index, field.end_index), (0, 4));
            assert_eq!(
                (out.0[0], out.0[23], pos.0[0], pos.0[13]),
                (0xa5, 0xa5, 0xa5, 0xa5)
            );

            let mut text = OddBuffer([0xa5; 96]);
            let src = text.put(&to_wide_z("~2000-02-29!"));
            let offset = pos.put(&[1i32]);
            assert_eq!(
                udat_parse_impl(fmt, src, -1, offset, err),
                951_782_400_000.0
            );
            assert_eq!(offset.read_unaligned(), 11);
            offset.write_unaligned(-1);
            assert_eq!(udat_parse_impl(fmt, src, 12, offset, err), 0.0);
            assert_eq!(offset.read_unaligned(), -1);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);

            err.write_unaligned(0);
            let copy = udat_clone(fmt, err);
            assert!(!copy.is_null());
            udat_set_2digit_year_start_impl(copy, 0.0, err);
            assert_eq!(udat_get_2digit_year_start_impl(copy, err), 0.0);
            udat_applyPattern(copy, 0, pattern.put(&to_wide_z("dd/MM/yy")), -1);
            let n = udat_toPattern(copy, 0, dest, 32, err);
            assert_eq!(read_u16_aligned(dest, n + 1), to_wide_z("dd/MM/yy"));
            let n = udat_toPattern(fmt, 0, dest, 32, err);
            assert_eq!(read_u16_aligned(dest, n + 1), to_wide_z("yyyy-MM-dd"));
            assert_eq!(udat_countSymbols(fmt, 1), 12);
            let n = udat_getSymbols(fmt, 1, 0, dest, 32, err);
            assert_eq!(read_u16_aligned(dest, n + 1), to_wide_z("January"));
            assert_eq!(udat_getSymbols(fmt, 1, -1, dest, 32, err), -1);
            assert_eq!(err.read_unaligned(), U_INDEX_OUTOFBOUNDS_ERROR);
            assert_eq!(read_u16_aligned(dest, n + 1), to_wide_z("January"));
            udat_close(copy);
            udat_close(fmt);
        }
    }

    #[test]
    fn icu_date_setters_copy_inputs_and_expire_borrowed_views() {
        unsafe {
            let mut err = 0;
            let fmt = udat_open(
                -2,
                -2,
                c"en_US".as_ptr(),
                to_wide_z("UTC").as_ptr(),
                -1,
                to_wide_z("HH:mm").as_ptr(),
                -1,
                &mut err,
            );
            let cal = ucal_open(
                to_wide_z("Asia/Tokyo").as_ptr(),
                -1,
                c"en_US".as_ptr(),
                1,
                &mut err,
            );
            let num = unum_open(
                1,
                std::ptr::null(),
                0,
                c"en_US".as_ptr(),
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!fmt.is_null() && !cal.is_null() && !num.is_null());
            let old_cal = udat_getCalendar(fmt);
            let old_num = udat_getNumberFormat(fmt);
            assert!(valid_calendar(old_cal) && !owned_calendar(old_cal));
            assert!(valid_number(old_num) && !owned_number(old_num));
            udat_setCalendar(fmt, cal);
            udat_setNumberFormat(fmt, num);
            assert!(!valid_calendar(old_cal) && !valid_number(old_num));
            assert!(owned_calendar(cal) && owned_number(num));
            ucal_close(cal);
            unum_close(num);
            let borrowed = udat_getCalendar(fmt);
            let number = udat_getNumberFormat(fmt);
            assert!(valid_calendar(borrowed) && valid_number(number));
            let mut out = [0u16; 32];
            let n = udat_format_impl(
                fmt,
                0.0,
                out.as_mut_ptr(),
                32,
                std::ptr::null_mut(),
                &mut err,
            );
            assert_eq!(&out[..n as usize + 1], to_wide_z("09:00"));
            assert!(!u_failure(err));
            udat_close(fmt);
            assert!(!valid_calendar(borrowed) && !valid_number(number));
        }
    }

    #[test]
    fn icu_date_style_ignores_unused_pattern_and_preserves_sticky_errors() {
        unsafe {
            let mut err = 0;
            let bad = std::ptr::dangling::<u16>();
            let fmt = udat_open(
                -1,
                2,
                c"en_US".as_ptr(),
                std::ptr::null(),
                0,
                bad,
                -2,
                &mut err,
            );
            assert!(!fmt.is_null() && !u_failure(err));
            udat_close(fmt);
            err = U_PARSE_ERROR;
            assert_eq!(ucal_get(std::ptr::null(), 0, &mut err), -1);
            assert_eq!(ucal_inDaylightTime(std::ptr::null(), &mut err), -1);
            assert_eq!(
                ucal_get_field_difference_impl(std::ptr::null_mut(), 0.0, 5, &mut err),
                0
            );
            let mut pos = 7;
            assert_eq!(
                udat_parse_impl(std::ptr::null(), bad, -1, &mut pos, &mut err),
                0.0
            );
            assert_eq!((pos, err), (7, U_PARSE_ERROR));

            err = 0;
            assert!(ucal_open(std::ptr::null(), 0, c"en_US".as_ptr(), 99, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert!(udat_open(
                99,
                2,
                c"en_US".as_ptr(),
                std::ptr::null(),
                0,
                bad,
                -2,
                &mut err
            )
            .is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn ubidi_set_para_pins_text_until_next_call_and_close() {
        unsafe {
            let bidi = ubidi_open();
            assert!(!bidi.is_null());

            // Mixed LTR ("abc ") + RTL Hebrew ("\u{05D0}\u{05D1}\u{05D2}")
            let mut guest_buf = to_wide_z("abc \u{05D0}\u{05D1}\u{05D2}");
            let mut err = U_ZERO_ERROR;
            ubidi_setPara(
                bidi,
                guest_buf.as_ptr(),
                (guest_buf.len() - 1) as i32,
                0xFE, // UBIDI_DEFAULT_LTR
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err), "ubidi_setPara failed with {err}");
            // Overwrite guest buffer to confirm UBiDi reads the pinned copy, not guest stack memory.
            guest_buf.fill(0);
            assert!(bidi::tests::pins_text(bidi));
            let dir = ubidi_getDirection(bidi);
            assert_eq!(dir, 2); // UBIDI_MIXED
            let runs = ubidi_countRuns(bidi, &mut err);
            assert!(!u_failure(err));
            assert_eq!(runs, 2);

            // Replace paragraph with pure LTR text
            let ltr = to_wide_z("hello");
            err = U_ZERO_ERROR;
            ubidi_setPara(
                bidi,
                ltr.as_ptr(),
                (ltr.len() - 1) as i32,
                0xFE,
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err));
            assert_eq!(ubidi_getDirection(bidi), 0); // UBIDI_LTR

            // A failed replacement leaves the previous native text alive.
            err = U_ZERO_ERROR;
            ubidi_setPara(bidi, std::ptr::null(), 0, 0, std::ptr::null_mut(), &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(ubidi_getLength(bidi), 5);
            assert!(bidi::tests::pins_text(bidi));

            // Re-pin and verify ubidi_close releases registry entry
            err = U_ZERO_ERROR;
            ubidi_setPara(
                bidi,
                ltr.as_ptr(),
                (ltr.len() - 1) as i32,
                0,
                std::ptr::null_mut(),
                &mut err,
            );
            assert!(!u_failure(err));
            assert!(bidi::tests::pins_text(bidi));
            ubidi_close(bidi);
            assert!(!bidi::tests::pins_text(bidi));
        }
    }

    #[test]
    fn collator_predicates_reject_invalid_handles_and_preserve_failed_status() {
        unsafe {
            let bad = 1usize as *mut c_void;
            let s = [97u16, 0];
            let mut err = U_INVALID_FORMAT_ERROR;
            assert!(ucol_open(bad.cast(), &mut err).is_null());
            assert_eq!(
                ucol_strcollUTF8(bad, bad.cast(), -1, null(), 1, &mut err),
                0
            );
            ucol_setAttribute(bad, 7, 17, &mut err);
            assert_eq!(ucol_getAttribute(bad, 7, &mut err), -1);
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            assert_eq!(ucol_equal(bad, s.as_ptr(), 1, s.as_ptr(), 1), 0);
            assert_eq!(ucol_greaterOrEqual(bad, s.as_ptr(), 1, s.as_ptr(), 1), 0);
            assert_eq!(ucol_getStrength(bad), -1);
            assert_eq!(ucol_getSortKey(bad, s.as_ptr(), 1, null_mut(), 0), 0);
            ucol_close(bad);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn collation_uses_checked_unaligned_text_status_and_sort_key_capacities() {
        unsafe {
            let mut status = [0xaau8; 8];
            let err = status
                .as_mut_ptr()
                .add(1 + (status.as_ptr() as usize & 1))
                .cast::<i32>();
            err.write_unaligned(0);
            let coll = ucol_open(c"root".as_ptr(), err);
            assert!(!coll.is_null());
            let mut text = [0xaau8; 8];
            let upper = text
                .as_mut_ptr()
                .add(1 + (text.as_ptr() as usize & 1))
                .cast::<u16>();
            upper.write_unaligned(b'A' as u16);
            upper.add(1).write_unaligned(0);
            let lower = [97u16];
            let b = [98u16];
            ucol_setStrength(coll, 0);
            assert_eq!(ucol_getStrength(coll), 0);
            assert_eq!(ucol_getAttribute(coll, 5, err), 0);
            assert_eq!(ucol_equal(coll, upper, -1, lower.as_ptr(), 1), 1);
            assert_eq!(ucol_greaterOrEqual(coll, upper, -1, lower.as_ptr(), 1), 1);
            assert_eq!(ucol_greater(coll, b.as_ptr(), 1, upper, -1), 1);
            assert!(ucol_strcoll(coll, upper, -1, b.as_ptr(), 1) < 0);
            assert_eq!(ucol_equal(coll, null(), 1, null(), 0), 0);
            assert_eq!(ucol_greaterOrEqual(coll, null(), 1, null(), 0), 0);
            let n = ucol_getSortKey(coll, upper, -1, null_mut(), 0);
            assert!((2..16).contains(&n));
            let mut key = [0xaau8; 18];
            assert_eq!(
                ucol_getSortKey(coll, upper, -1, key.as_mut_ptr().add(1), n),
                n
            );
            assert_eq!(key[0], 0xaa);
            assert_eq!(key[n as usize], 0);
            assert_eq!(key[n as usize + 1], 0xaa);
            assert_eq!(ucol_getSortKey(coll, upper, -1, null_mut(), n), 0);
            assert_eq!(ucol_getSortKey(coll, null(), 1, key.as_mut_ptr(), n), 0);
            assert_eq!(key[0], 0xaa);
            ucol_setAttribute(coll, 7, 17, err);
            assert_eq!(ucol_getAttribute(coll, 7, err), 17);
            assert!(ucol_strcollUTF8(coll, c"2".as_ptr(), -1, c"10".as_ptr(), 2, err) < 0);
            assert_eq!(
                ucol_strcollUTF8(
                    coll,
                    [0xffu8].as_ptr().cast(),
                    1,
                    c"\u{fffd}".as_ptr(),
                    -1,
                    err
                ),
                0
            );
            assert!(err.read_unaligned() <= 0);
            assert_eq!(ucol_strcollUTF8(coll, null(), 1, c"x".as_ptr(), 1, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            ucol_close(coll);
            err.write_unaligned(0);
            assert_eq!(ucol_getAttribute(coll, 7, err), -1);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(status[0], 0xaa);
            assert_eq!(status[7], 0xaa);
        }
    }

    fn odd(slot: &mut u64) -> *mut i32 {
        std::ptr::from_mut(slot).cast::<u8>().wrapping_add(1).cast()
    }

    #[test]
    fn locale_parts_and_in_place_conversion_obey_byte_capacities() {
        unsafe {
            let mut slot = 0;
            let err = odd(&mut slot);
            let mut bytes = [b'?'; 48];
            let out = bytes.as_mut_ptr().add(1).cast();
            let id = c"zh-hANT-tw-posix@currency=USD".as_ptr();
            macro_rules! part {
                ($f:ident, $expected:literal) => {{
                    bytes.fill(b'?');
                    let len = $f(id, out, 46, err);
                    assert_eq!(len as usize, $expected.len(), stringify!($f));
                    assert_eq!(err.read_unaligned(), 0);
                    assert_eq!(CStr::from_ptr(out).to_bytes(), $expected);
                    assert_eq!((bytes[0], bytes[len as usize + 2]), (b'?', b'?'));
                }};
            }
            part!(uloc_getName, b"zh_Hant_TW_POSIX@currency=USD");
            part!(uloc_canonicalize, b"zh_Hant_TW_POSIX@currency=USD");
            part!(uloc_getBaseName, b"zh_Hant_TW_POSIX");
            part!(uloc_getLanguage, b"zh");
            part!(uloc_getScript, b"Hant");
            part!(uloc_getCountry, b"TW");
            part!(uloc_getVariant, b"POSIX");

            bytes.fill(b'?');
            assert_eq!(uloc_getName(c"fr-ca".as_ptr(), null_mut(), 0, err), 5);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            err.write_unaligned(0);
            assert_eq!(uloc_getName(c"fr-ca".as_ptr(), out, 3, err), 5);
            assert_eq!(&bytes[..5], b"?fr_?");
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            err.write_unaligned(0);
            assert_eq!(uloc_getName(c"fr-ca".as_ptr(), out, 5, err), 5);
            assert_eq!(&bytes[..7], b"?fr_CA?");
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            bytes[6] = 0;
            assert_eq!(uloc_getParent(out, out, 6, err), 2);
            assert_eq!(&bytes[..7], b"?fr\0CA\0");
            assert_eq!(err.read_unaligned(), 0);
        }
    }

    #[test]
    fn locale_tags_report_the_parsed_prefix_on_overflow_and_reject_missing_sources() {
        unsafe {
            let mut slots = [0; 2];
            let err = odd(&mut slots[0]);
            let length = odd(&mut slots[1]);
            let mut bytes = [b'?'; 16];
            let out = bytes.as_mut_ptr().cast();
            let tag = c"zh-Hant-TW-!".as_ptr();
            assert_eq!(uloc_forLanguageTag(tag, out, 3, length, err), 10);
            assert_eq!(length.read_unaligned(), 10);
            assert_eq!(&bytes[..4], b"zh_?");
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            err.write_unaligned(0);
            assert_eq!(uloc_forLanguageTag(tag, out, 16, null_mut(), err), 10);
            assert_eq!(CStr::from_ptr(out), c"zh_Hant_TW");
            assert_eq!(uloc_toLanguageTag(out, out, 16, 1, err), 10);
            assert_eq!(CStr::from_ptr(out), c"zh-Hant-TW");
            assert_eq!(err.read_unaligned(), 0);
            let before = bytes;
            assert_eq!(uloc_forLanguageTag(null(), out, 16, length, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(length.read_unaligned(), 10);
            err.write_unaligned(0);
            assert_eq!(uloc_toLanguageTag(null(), out, 16, 0, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(bytes, before);
            assert_eq!(
                crate::lookup("icu.dll", "uloc_forLanguageTag"),
                Some(uloc_forLanguageTag as *const ())
            );
        }
    }

    #[test]
    fn locale_errors_leave_untouched_outputs_and_short_circuit_bad_addresses() {
        unsafe {
            let invalid = 1usize as *const c_char;
            let mut err = U_INVALID_STATE_ERROR;
            let mut bytes = [b'?'; 8];
            let out = bytes.as_mut_ptr().cast();
            assert_eq!(
                uloc_forLanguageTag(invalid, out, i32::MAX, 1usize as *mut i32, &mut err),
                0
            );
            assert_eq!(err, U_INVALID_STATE_ERROR);
            assert_eq!(uloc_getName(invalid, out, 8, null_mut()), 0);
            err = 0;
            assert_eq!(uloc_getCountry(invalid, out, 8, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(
                uloc_getName(c"fr".as_ptr(), null_mut(), i32::MAX, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(uloc_getParent(c"fr_CA".as_ptr(), out, -1, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(
                uloc_forLanguageTag(c"en".as_ptr(), out, 8, 1usize as *mut i32, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            let short = crate::heap::alloc(3, false).cast::<c_char>();
            assert!(!short.is_null());
            short.write_bytes(b'x', 3);
            err = 0;
            assert_eq!(uloc_getLanguage(short, out, 8, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(uloc_getLocaleForLCID(0x040c, short, 6, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(short.read(), b'x' as c_char);
            assert!(crate::heap::free(short.cast()));
            assert_eq!(bytes, [b'?'; 8]);
        }
    }

    #[test]
    fn locale_codes_and_availability_preserve_misses() {
        unsafe {
            let mut err = 0;
            let mut out = [0i8; 8];
            assert_eq!(
                uloc_getLocaleForLCID(0x040c, out.as_mut_ptr(), 8, &mut err),
                5
            );
            assert_eq!(err, 0);
            assert_eq!(CStr::from_ptr(out.as_ptr()), c"fr_FR");
            assert_eq!(uloc_getLCID(out.as_ptr()), 0x040c);
            assert_eq!(uloc_getLCID(null()), 0);
            assert_eq!(CStr::from_ptr(uloc_getISO3Language(out.as_ptr())), c"fra");
            assert_eq!(CStr::from_ptr(uloc_getISO3Country(out.as_ptr())), c"FRA");
            assert_eq!(CStr::from_ptr(uloc_getISO3Country(c"fr".as_ptr())), c"");
            assert_eq!(uloc_isRightToLeft(c"ar_EG".as_ptr()), 1);
            let count = uloc_countAvailable();
            assert!(count > 1);
            assert!(!uloc_getAvailable(count - 1).is_null());
            assert!(uloc_getAvailable(count).is_null());
            assert!(uloc_getAvailable(-1).is_null());
        }
    }

    #[test]
    fn guest_default_locale_is_interned_and_leaves_apple_icu_unchanged() {
        struct Restore(*const c_char);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    let _ = locale::set_default_locale(self.0);
                }
            }
        }
        unsafe {
            let _restore = Restore(locale::optional_locale(null()).unwrap());
            let host_get =
                icu_sym!("uloc_getDefault", unsafe extern "C" fn() -> *const c_char).unwrap();
            let host = CStr::from_ptr(host_get()).to_owned();
            let mut slot = 0;
            let err = odd(&mut slot);
            err.write_unaligned(U_USING_FALLBACK_WARNING);
            uloc_setDefault(c"fr-ca".as_ptr(), err);
            assert_eq!(err.read_unaligned(), U_USING_FALLBACK_WARNING);
            let retained = uloc_getDefault();
            assert_eq!(CStr::from_ptr(retained), c"fr_CA");
            assert_eq!(CStr::from_ptr(uloc_getISO3Country(null())), c"CAN");
            assert_eq!(CStr::from_ptr(host_get()), host.as_c_str());
            let mut out = [0i8; 12];
            err.write_unaligned(0);
            assert_eq!(uloc_getLanguage(null(), out.as_mut_ptr(), 12, err), 2);
            assert_eq!(CStr::from_ptr(out.as_ptr()), c"fr");
            assert_eq!(uloc_getLanguage(c"".as_ptr(), out.as_mut_ptr(), 12, err), 0);
            uloc_setDefault(c"ar_EG".as_ptr(), err);
            assert_eq!(uloc_isRightToLeft(null()), 1);
            assert_eq!(CStr::from_ptr(retained), c"fr_CA");
            uloc_setDefault(c"fr_CA".as_ptr(), err);
            assert_eq!(uloc_getDefault(), retained);
            uloc_setDefault(c"fr_CA@x=".as_ptr(), err);
            assert_eq!(uloc_getDefault(), retained);
            assert_eq!(err.read_unaligned(), 0);
            err.write_unaligned(U_INVALID_STATE_ERROR);
            uloc_setDefault(1usize as *const c_char, err);
            assert_eq!(uloc_getDefault(), retained);
            assert_eq!(err.read_unaligned(), U_INVALID_STATE_ERROR);
            err.write_unaligned(0);
            uloc_setDefault(null(), err);
            assert_eq!(CStr::from_ptr(uloc_getDefault()), host.as_c_str());
            assert_eq!(CStr::from_ptr(retained), c"fr_CA");
            assert_eq!(CStr::from_ptr(host_get()), host.as_c_str());
        }
    }
}
