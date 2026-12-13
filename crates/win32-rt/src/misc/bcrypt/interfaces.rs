//! CNG user-mode primitive provider discovery. Wine 12.0-rc2
//! dlls/bcrypt/bcrypt.spec (Wine project authors, LGPL-2.1-or-later) lists
//! these by name only. Table order and prototypes follow the Windows SDK
//! bcrypt_provider.h BCRYPT_*_FUNCTION_TABLE and BCrypt*Fn declarations.

use super::*;
use std::ptr;

unsafe fn check_algorithm(class: u32, algorithm: *const u16) -> Result<(), i32> {
    let name = configuration::identifier(algorithm)?;
    if cng_algorithms().any(|a| a.class() == class && a.name.eq_ignore_ascii_case(&name)) {
        Ok(())
    } else {
        Err(STATUS_NOT_FOUND)
    }
}

// The provider SPI takes three arguments. The public entry point has a
// fourth, pszImplementation, before dwFlags. Never reuse that ABI in slot 0.
unsafe extern "win64" fn open<const CLASS: u32>(
    handle: *mut *mut c_void,
    algorithm: *const u16,
    flags: u32,
) -> i32 {
    if handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if let Err(status) = check_algorithm(CLASS, algorithm) {
        handle.write_unaligned(ptr::null_mut());
        return status;
    }
    BCryptOpenAlgorithmProvider(handle, algorithm, ptr::null(), flags)
}

#[repr(C)]
struct Interface<const CLASS: u32, const N: usize> {
    version: [u16; 2],
    padding: u32,
    common: [*const (); 4],
    methods: [*const (); N],
}

// The immutable tables only contain static function addresses and nulls.
unsafe impl<const CLASS: u32, const N: usize> Sync for Interface<CLASS, N> {}

impl<const CLASS: u32, const N: usize> Interface<CLASS, N> {
    const fn new(methods: [*const (); N]) -> Self {
        Self {
            version: [1, 0],
            padding: 0,
            common: [
                open::<CLASS> as *const (),
                BCryptGetProperty as *const (),
                BCryptSetProperty as *const (),
                BCryptCloseAlgorithmProvider as *const (),
            ],
            methods,
        }
    }

    unsafe fn publish(
        &'static self,
        provider: *const u16,
        algorithm: *const u16,
        out: *mut *const c_void,
        flags: u32,
    ) -> i32 {
        if out.is_null() || flags != 0 {
            return STATUS_INVALID_PARAMETER;
        }
        match configuration::identifier(provider) {
            Ok(name) if name.eq_ignore_ascii_case(MS_PRIMITIVE_PROVIDER) => (),
            Ok(name) => {
                let Some(reg) = configuration::registration::find(&name) else { return STATUS_NOT_FOUND };
                let function = if CLASS == BCRYPT_RNG_INTERFACE {
                    String::from("RNG")
                } else {
                    match configuration::identifier(algorithm) {
                        Ok(function) => function,
                        Err(status) => return status,
                    }
                };
                if !reg.supports(&function) {
                    return STATUS_NOT_FOUND;
                }
            }
            Err(status) => return status,
        }
        if CLASS != BCRYPT_RNG_INTERFACE {
            if let Err(status) = check_algorithm(CLASS, algorithm) {
                return status;
            }
        }

        // Register on every retrieval, even if the process installed a new
        // dispatch table after a previous query. Fail before publishing if
        // a translated guest would see uncallable host code.
        if !crate::has_native_va_registrar() {
            return STATUS_NOT_SUPPORTED;
        }
        for &function in self.common.iter().chain(&self.methods) {
            if !function.is_null() {
                crate::register_native_va(function as u64, function as usize);
                if crate::is_unregistered_host_text(function as usize) {
                    return STATUS_NOT_SUPPORTED;
                }
            }
        }
        out.write_unaligned(ptr::from_ref(self).cast());
        STATUS_SUCCESS
    }
}

static CIPHER: Interface<BCRYPT_CIPHER_INTERFACE, 7> = Interface::new([
    BCryptGenerateSymmetricKey as *const (),
    BCryptEncrypt as *const (),
    BCryptDecrypt as *const (),
    BCryptImportKey as *const (),
    BCryptExportKey as *const (),
    BCryptDuplicateKey as *const (),
    BCryptDestroyKey as *const (),
]);

static HASH: Interface<BCRYPT_HASH_INTERFACE, 7> = Interface::new([
    BCryptCreateHash as *const (),
    BCryptHashData as *const (),
    BCryptFinishHash as *const (),
    BCryptDuplicateHash as *const (),
    BCryptDestroyHash as *const (),
    // A v1 provider does not advertise the v2 multi-hash operations.
    ptr::null(),
    ptr::null(),
]);

static ASYMMETRIC: Interface<BCRYPT_ASYMMETRIC_ENCRYPTION_INTERFACE, 9> = Interface::new([
    BCryptGenerateKeyPair as *const (),
    BCryptFinalizeKeyPair as *const (),
    BCryptEncrypt as *const (),
    BCryptDecrypt as *const (),
    BCryptImportKeyPair as *const (),
    BCryptExportKey as *const (),
    BCryptDestroyKey as *const (),
    BCryptSignHash as *const (),
    BCryptVerifySignature as *const (),
]);

static SECRET_AGREEMENT: Interface<BCRYPT_SECRET_AGREEMENT_INTERFACE, 8> = Interface::new([
    BCryptSecretAgreement as *const (),
    BCryptDeriveKey as *const (),
    BCryptDestroySecret as *const (),
    BCryptGenerateKeyPair as *const (),
    BCryptFinalizeKeyPair as *const (),
    BCryptImportKeyPair as *const (),
    BCryptExportKey as *const (),
    BCryptDestroyKey as *const (),
]);

static SIGNATURE: Interface<BCRYPT_SIGNATURE_INTERFACE, 7> = Interface::new([
    BCryptGenerateKeyPair as *const (),
    BCryptFinalizeKeyPair as *const (),
    BCryptSignHash as *const (),
    BCryptVerifySignature as *const (),
    BCryptImportKeyPair as *const (),
    BCryptExportKey as *const (),
    BCryptDestroyKey as *const (),
]);

static RNG: Interface<BCRYPT_RNG_INTERFACE, 1> = Interface::new([BCryptGenRandom as *const ()]);

const _: () = {
    assert!(std::mem::size_of_val(&CIPHER) == 96);
    assert!(std::mem::size_of_val(&HASH) == 96);
    assert!(std::mem::size_of_val(&ASYMMETRIC) == 112);
    assert!(std::mem::size_of_val(&SECRET_AGREEMENT) == 104);
    assert!(std::mem::size_of_val(&SIGNATURE) == 96);
    assert!(std::mem::size_of_val(&RNG) == 48);
};

pub unsafe extern "win64" fn GetCipherInterface(
    provider: *const u16,
    algorithm: *const u16,
    out: *mut *const c_void,
    flags: u32,
) -> i32 {
    CIPHER.publish(provider, algorithm, out, flags)
}

pub unsafe extern "win64" fn GetHashInterface(
    provider: *const u16,
    algorithm: *const u16,
    out: *mut *const c_void,
    flags: u32,
) -> i32 {
    HASH.publish(provider, algorithm, out, flags)
}

pub unsafe extern "win64" fn GetAsymmetricEncryptionInterface(
    provider: *const u16,
    algorithm: *const u16,
    out: *mut *const c_void,
    flags: u32,
) -> i32 {
    ASYMMETRIC.publish(provider, algorithm, out, flags)
}

pub unsafe extern "win64" fn GetSecretAgreementInterface(
    provider: *const u16,
    algorithm: *const u16,
    out: *mut *const c_void,
    flags: u32,
) -> i32 {
    SECRET_AGREEMENT.publish(provider, algorithm, out, flags)
}

pub unsafe extern "win64" fn GetSignatureInterface(
    provider: *const u16,
    algorithm: *const u16,
    out: *mut *const c_void,
    flags: u32,
) -> i32 {
    SIGNATURE.publish(provider, algorithm, out, flags)
}

pub unsafe extern "win64" fn GetRngInterface(
    provider: *const u16,
    out: *mut *const c_void,
    flags: u32,
) -> i32 {
    RNG.publish(provider, ptr::null(), out, flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z as w;
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;

    type Get = unsafe extern "win64" fn(*const u16, *const u16, *mut *const c_void, u32) -> i32;
    type GetRng = unsafe extern "win64" fn(*const u16, *mut *const c_void, u32) -> i32;
    type Open = unsafe extern "win64" fn(*mut *mut c_void, *const u16, u32) -> i32;
    type Property =
        unsafe extern "win64" fn(*mut c_void, *const u16, *mut u8, u32, *mut u32, u32) -> i32;
    type Close = unsafe extern "win64" fn(*mut c_void, u32) -> i32;

    static REGISTERED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    fn record(va: u64, address: usize) {
        if address != 0 && va as usize == address {
            REGISTERED.lock().unwrap().push(address);
        }
    }
    fn decline_registration(_: u64, _: usize) {}
    fn missing(address: usize) -> bool {
        !REGISTERED.lock().unwrap().contains(&address)
    }

    // win32-rt tests run serially. Restore both process-wide callbacks even
    // when an assertion fails, without registering unrelated internal thunks.
    struct SavedCallbacks(usize, usize);
    impl Drop for SavedCallbacks {
        fn drop(&mut self) {
            crate::NATIVE_VA_REGISTRAR.store(self.0, Ordering::Release);
            crate::UNREGISTERED_HOST_TEXT_CHECKER.store(self.1, Ordering::Release);
        }
    }

    #[test]
    fn static_v1_tables_register_every_slot_and_use_the_spi_open_abi() {
        let _restore = SavedCallbacks(
            crate::NATIVE_VA_REGISTRAR.swap(0, Ordering::AcqRel),
            crate::UNREGISTERED_HOST_TEXT_CHECKER
                .swap(missing as *const () as usize, Ordering::AcqRel),
        );
        let provider = w(MS_PRIMITIVE_PROVIDER);
        let sha = w("SHA256");
        let mut raw = [0xa5u8; 10];
        unsafe {
            let out = raw.as_mut_ptr().add(1).cast::<*const c_void>();
            assert_eq!(
                GetHashInterface(provider.as_ptr(), sha.as_ptr(), out, 0),
                STATUS_NOT_SUPPORTED
            );
            REGISTERED.lock().unwrap().clear();
            crate::NATIVE_VA_REGISTRAR.store(
                decline_registration as *const () as usize,
                Ordering::Release,
            );
            assert_eq!(
                GetHashInterface(provider.as_ptr(), sha.as_ptr(), out, 0),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(raw, [0xa5; 10]);
            crate::NATIVE_VA_REGISTRAR.store(record as *const () as usize, Ordering::Release);
            assert_eq!(
                GetHashInterface(provider.as_ptr(), sha.as_ptr(), ptr::null_mut(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GetCipherInterface(provider.as_ptr(), sha.as_ptr(), out, 0),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                GetRngInterface(w("unavailable").as_ptr(), out, 0),
                STATUS_NOT_FOUND
            );
            assert_eq!(
                GetSignatureInterface(provider.as_ptr(), ptr::null(), out, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GetHashInterface(provider.as_ptr(), sha.as_ptr(), out, 1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(raw, [0xa5; 10]);

            let getters: [(&str, Option<Get>, &str, u32, usize); 6] = [
                (
                    "GetCipherInterface",
                    Some(GetCipherInterface),
                    "AES",
                    BCRYPT_CIPHER_INTERFACE,
                    11,
                ),
                (
                    "GetHashInterface",
                    Some(GetHashInterface),
                    "sha256",
                    BCRYPT_HASH_INTERFACE,
                    9,
                ),
                (
                    "GetAsymmetricEncryptionInterface",
                    Some(GetAsymmetricEncryptionInterface),
                    "RSA",
                    BCRYPT_ASYMMETRIC_ENCRYPTION_INTERFACE,
                    13,
                ),
                (
                    "GetSecretAgreementInterface",
                    Some(GetSecretAgreementInterface),
                    "ECDH_P256",
                    BCRYPT_SECRET_AGREEMENT_INTERFACE,
                    12,
                ),
                (
                    "GetSignatureInterface",
                    Some(GetSignatureInterface),
                    "RSA_SIGN",
                    BCRYPT_SIGNATURE_INTERFACE,
                    11,
                ),
                ("GetRngInterface", None, "RNG", BCRYPT_RNG_INTERFACE, 5),
            ];
            let rng: GetRng = GetRngInterface;
            for (name, getter, algorithm, class, count) in getters {
                let expected = getter.map_or(rng as *const (), |f| f as *const ());
                for dll in ["bcrypt.dll", "bcryptprimitives.dll"] {
                    assert_eq!(crate::lookup(dll, name), Some(expected));
                }
                let alg = w(algorithm);
                let mut table = ptr::null::<c_void>();
                for _ in 0..2 {
                    REGISTERED.lock().unwrap().clear();
                    let status = match getter {
                        Some(get) => get(provider.as_ptr(), alg.as_ptr(), out, 0),
                        None => rng(provider.as_ptr(), out, 0),
                    };
                    assert_eq!(status, STATUS_SUCCESS, "{name}");
                    let current = out.read_unaligned();
                    assert!(!current.is_null());
                    if !table.is_null() {
                        assert_eq!(table, current);
                    }
                    table = current;
                    assert_eq!(table.cast::<u32>().read_unaligned(), 1); // v1.0
                    let methods = table.cast::<usize>().add(1);
                    let recorded = REGISTERED.lock().unwrap().clone();
                    assert_eq!(recorded.len(), count);
                    for (i, address) in recorded.into_iter().enumerate() {
                        assert_eq!(methods.add(i).read_unaligned(), address);
                    }
                    assert_ne!(
                        methods.read_unaligned(),
                        BCryptOpenAlgorithmProvider as *const () as usize
                    );
                    let operations: &[&str] = match class {
                        BCRYPT_CIPHER_INTERFACE => &[
                            "GenerateSymmetricKey",
                            "Encrypt",
                            "Decrypt",
                            "ImportKey",
                            "ExportKey",
                            "DuplicateKey",
                            "DestroyKey",
                        ],
                        BCRYPT_HASH_INTERFACE => &[
                            "CreateHash",
                            "HashData",
                            "FinishHash",
                            "DuplicateHash",
                            "DestroyHash",
                        ],
                        BCRYPT_ASYMMETRIC_ENCRYPTION_INTERFACE => &[
                            "GenerateKeyPair",
                            "FinalizeKeyPair",
                            "Encrypt",
                            "Decrypt",
                            "ImportKeyPair",
                            "ExportKey",
                            "DestroyKey",
                            "SignHash",
                            "VerifySignature",
                        ],
                        BCRYPT_SECRET_AGREEMENT_INTERFACE => &[
                            "SecretAgreement",
                            "DeriveKey",
                            "DestroySecret",
                            "GenerateKeyPair",
                            "FinalizeKeyPair",
                            "ImportKeyPair",
                            "ExportKey",
                            "DestroyKey",
                        ],
                        BCRYPT_SIGNATURE_INTERFACE => &[
                            "GenerateKeyPair",
                            "FinalizeKeyPair",
                            "SignHash",
                            "VerifySignature",
                            "ImportKeyPair",
                            "ExportKey",
                            "DestroyKey",
                        ],
                        BCRYPT_RNG_INTERFACE => &["GenRandom"],
                        _ => unreachable!(),
                    };
                    let common = ["GetProperty", "SetProperty", "CloseAlgorithmProvider"];
                    for (i, suffix) in common.iter().chain(operations).enumerate() {
                        let export =
                            crate::lookup("bcrypt.dll", &format!("BCrypt{suffix}")).unwrap();
                        assert_eq!(
                            methods.add(i + 1).read_unaligned(),
                            export as usize,
                            "{name} {suffix}"
                        );
                    }
                    if class == BCRYPT_HASH_INTERFACE {
                        assert_eq!(methods.add(9).read_unaligned(), 0);
                        assert_eq!(methods.add(10).read_unaligned(), 0);
                    }
                }

                let methods = table.cast::<usize>().add(1);
                let open: Open = std::mem::transmute(methods.read_unaligned());
                let property: Property = std::mem::transmute(methods.add(1).read_unaligned());
                let close: Close = std::mem::transmute(methods.add(3).read_unaligned());
                let mut handle = ptr::null_mut();
                let other = if class == BCRYPT_HASH_INTERFACE {
                    "AES"
                } else {
                    "SHA256"
                };
                assert_eq!(open(&mut handle, w(other).as_ptr(), 0), STATUS_NOT_FOUND);
                assert!(handle.is_null());
                assert_eq!(open(&mut handle, alg.as_ptr(), 0), STATUS_SUCCESS);
                assert!(!handle.is_null());
                let mut kind = [0u8; 4];
                let mut size = 0;
                assert_eq!(
                    property(
                        handle,
                        w("PrimitiveType").as_ptr(),
                        kind.as_mut_ptr(),
                        4,
                        &mut size,
                        0
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!((size, u32::from_le_bytes(kind)), (4, class));
                assert_eq!(close(handle, 0), STATUS_SUCCESS);
            }
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
        }
    }
}
