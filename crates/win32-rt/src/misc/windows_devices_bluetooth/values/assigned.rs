//! Bluetooth SIG assigned numbers exposed by Windows.Devices.Bluetooth.
//!
//! Method order, result widths and interface IDs follow the Windows SDK
//! Windows.Devices.Bluetooth.winmd and Windows.Devices.Bluetooth.GenericAttributeProfile.winmd.
//! Numeric values follow the Bluetooth SIG Assigned Numbers (GATT services,
//! characteristics, descriptors, characteristic presentation format, GAP
//! appearance, advertising data types), Core Vol 3 Part F section 3.4.1.1,
//! and the corresponding Windows SDK bthledef.h constants. None depend on
//! the presence of a radio or a particular Bluetooth device.

use super::*;

const SERVICES: &str = "Windows.Devices.Bluetooth.GenericAttributeProfile.GattServiceUuids";
const CHARACTERISTICS: &str =
    "Windows.Devices.Bluetooth.GenericAttributeProfile.GattCharacteristicUuids";
const DESCRIPTORS: &str = "Windows.Devices.Bluetooth.GenericAttributeProfile.GattDescriptorUuids";
const FORMATS: &str =
    "Windows.Devices.Bluetooth.GenericAttributeProfile.GattPresentationFormatTypes";
const ERRORS: &str = "Windows.Devices.Bluetooth.GenericAttributeProfile.GattProtocolError";
const CATEGORIES: &str = "Windows.Devices.Bluetooth.BluetoothLEAppearanceCategories";
const SUBCATEGORIES: &str = "Windows.Devices.Bluetooth.BluetoothLEAppearanceSubcategories";
const AD_TYPES: &str = "Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementDataTypes";

const IID_SERVICES: Guid = guid("6dc57058-9aba-4417-b8f2-dce016d34ee2");
const IID_SERVICES2: Guid = guid("d2ae94f5-3d15-4f79-9c0c-eaafa675155c");
const IID_CHARACTERISTICS: Guid = guid("58fa4586-b1de-470c-b7de-0d11ff44f4b7");
const IID_CHARACTERISTICS2: Guid = guid("1855b425-d46e-4a2c-9c3f-ed6dea29e7be");
const IID_DESCRIPTORS: Guid = guid("a6f862ce-9cfc-42f1-9185-ff37b75181d3");
const IID_FORMATS: Guid = guid("faf1ba0a-30ba-409c-bef7-cffb6d03b8fb");
const IID_ERRORS: Guid = guid("ca46c5c5-0ecc-4809-bea3-cf79bc991e37");
const IID_CATEGORIES: Guid = guid("6d4d54fe-046a-4185-aab6-824cf0610861");
const IID_SUBCATEGORIES: Guid = guid("e57ba606-2144-415a-8312-71ccf291f8d1");
const IID_AD_TYPES: Guid = guid("3bb6472f-0606-434b-a76e-74159f0684d3");

unsafe extern "win64" fn uuid<const ID: u16>(_: *mut c_void, out: *mut Guid) -> HRESULT {
    write(out, bluetooth_uuid(u32::from(ID)))
}
unsafe extern "win64" fn byte<const ID: u8>(_: *mut c_void, out: *mut u8) -> HRESULT {
    write(out, ID)
}
unsafe extern "win64" fn word<const ID: u16>(_: *mut c_void, out: *mut u16) -> HRESULT {
    write(out, ID)
}

// Keep the SDK slot names beside the assigned values. Each expansion has a
// separate stable vtable, even when two interfaces have the same slot count.
macro_rules! numbers {
    ($second:literal, $getter:ident; $($name:ident = $id:literal),+ $(,)?) => {{
        const SLOTS: usize = 6 + [$(stringify!($name)),+].len();
        static TABLE: OnceLock<[usize; SLOTS]> = OnceLock::new();
        register_vtable_once(&TABLE, || [
            btds_qi::<$second> as *const () as usize,
            btds_add_ref::<$second> as *const () as usize,
            btds_release::<$second> as *const () as usize,
            btds_get_iids::<$second> as *const () as usize,
            btds_get_rcn::<$second> as *const () as usize,
            btds_get_trust::<$second> as *const () as usize,
            $( $getter::<$id> as *const () as usize, )+
        ])
    }};
}

pub(super) fn primary(name: &str) -> Option<(&'static str, Guid, *const usize)> {
    Some(match name {
        SERVICES => (
            SERVICES,
            IID_SERVICES,
            numbers!(false, uuid;
                Battery = 0x180f, BloodPressure = 0x1810, CyclingSpeedAndCadence = 0x1816,
                GenericAccess = 0x1800, GenericAttribute = 0x1801, Glucose = 0x1808,
                HealthThermometer = 0x1809, HeartRate = 0x180d, RunningSpeedAndCadence = 0x1814,
            ),
        ),
        CHARACTERISTICS => (
            CHARACTERISTICS,
            IID_CHARACTERISTICS,
            numbers!(false, uuid;
                BatteryLevel = 0x2a19, BloodPressureFeature = 0x2a49, BloodPressureMeasurement = 0x2a35,
                BodySensorLocation = 0x2a38, CscFeature = 0x2a5c, CscMeasurement = 0x2a5b,
                GlucoseFeature = 0x2a51, GlucoseMeasurement = 0x2a18, GlucoseMeasurementContext = 0x2a34,
                HeartRateControlPoint = 0x2a39, HeartRateMeasurement = 0x2a37, IntermediateCuffPressure = 0x2a36,
                IntermediateTemperature = 0x2a1e, MeasurementInterval = 0x2a21, RecordAccessControlPoint = 0x2a52,
                RscFeature = 0x2a54, RscMeasurement = 0x2a53, SCControlPoint = 0x2a55, SensorLocation = 0x2a5d,
                TemperatureMeasurement = 0x2a1c, TemperatureType = 0x2a1d,
            ),
        ),
        DESCRIPTORS => (
            DESCRIPTORS,
            IID_DESCRIPTORS,
            numbers!(false, uuid;
                CharacteristicAggregateFormat = 0x2905, CharacteristicExtendedProperties = 0x2900,
                CharacteristicPresentationFormat = 0x2904, CharacteristicUserDescription = 0x2901,
                ClientCharacteristicConfiguration = 0x2902, ServerCharacteristicConfiguration = 0x2903,
            ),
        ),
        FORMATS => (
            FORMATS,
            IID_FORMATS,
            numbers!(false, byte;
                Boolean = 1, Bit2 = 2, Nibble = 3, UInt8 = 4, UInt12 = 5, UInt16 = 6,
                UInt24 = 7, UInt32 = 8, UInt48 = 9, UInt64 = 10, UInt128 = 11, SInt8 = 12,
                SInt12 = 13, SInt16 = 14, SInt24 = 15, SInt32 = 16, SInt48 = 17,
                SInt64 = 18, SInt128 = 19, Float32 = 20, Float64 = 21, SFloat = 22,
                Float = 23, DUInt16 = 24, Utf8 = 25, Utf16 = 26, Struct = 27,
            ),
        ),
        ERRORS => (
            ERRORS,
            IID_ERRORS,
            numbers!(false, byte;
                InvalidHandle = 1, ReadNotPermitted = 2, WriteNotPermitted = 3, InvalidPdu = 4,
                InsufficientAuthentication = 5, RequestNotSupported = 6, InvalidOffset = 7,
                InsufficientAuthorization = 8, PrepareQueueFull = 9, AttributeNotFound = 10,
                AttributeNotLong = 11, InsufficientEncryptionKeySize = 12,
                InvalidAttributeValueLength = 13, UnlikelyError = 14, InsufficientEncryption = 15,
                UnsupportedGroupType = 16, InsufficientResources = 17,
            ),
        ),
        CATEGORIES => (
            CATEGORIES,
            IID_CATEGORIES,
            numbers!(false, word;
                Uncategorized = 0, Phone = 1, Computer = 2, Watch = 3, Clock = 4, Display = 5,
                RemoteControl = 6, EyeGlasses = 7, Tag = 8, Keyring = 9, MediaPlayer = 10,
                BarcodeScanner = 11, Thermometer = 12, HeartRate = 13, BloodPressure = 14,
                HumanInterfaceDevice = 15, GlucoseMeter = 16, RunningWalking = 17, Cycling = 18,
                PulseOximeter = 49, WeightScale = 50, OutdoorSportActivity = 81,
            ),
        ),
        SUBCATEGORIES => (
            SUBCATEGORIES,
            IID_SUBCATEGORIES,
            numbers!(false, word;
                Generic = 0, SportsWatch = 1, ThermometerEar = 1, HeartRateBelt = 1,
                BloodPressureArm = 1, BloodPressureWrist = 2, Keyboard = 1, Mouse = 2,
                Joystick = 3, Gamepad = 4, DigitizerTablet = 5, CardReader = 6, DigitalPen = 7,
                BarcodeScanner = 8, RunningWalkingInShoe = 1, RunningWalkingOnShoe = 2,
                RunningWalkingOnHip = 3, CyclingComputer = 1, CyclingSpeedSensor = 2,
                CyclingCadenceSensor = 3, CyclingPowerSensor = 4, CyclingSpeedCadenceSensor = 5,
                OximeterFingertip = 1, OximeterWristWorn = 2, LocationDisplay = 1,
                LocationNavigationDisplay = 2, LocationPod = 3, LocationNavigationPod = 4,
            ),
        ),
        AD_TYPES => (
            AD_TYPES,
            IID_AD_TYPES,
            numbers!(false, byte;
                Flags = 0x01, IncompleteService16BitUuids = 0x02, CompleteService16BitUuids = 0x03,
                IncompleteService32BitUuids = 0x04, CompleteService32BitUuids = 0x05,
                IncompleteService128BitUuids = 0x06, CompleteService128BitUuids = 0x07,
                ShortenedLocalName = 0x08, CompleteLocalName = 0x09, TxPowerLevel = 0x0a,
                PeripheralConnectionIntervalRange = 0x12, ServiceSolicitation16BitUuids = 0x14,
                ServiceSolicitation32BitUuids = 0x1f, ServiceSolicitation128BitUuids = 0x15,
                ServiceData16BitUuids = 0x16, ServiceData32BitUuids = 0x20, ServiceData128BitUuids = 0x21,
                PublicTargetAddress = 0x17, RandomTargetAddress = 0x18, Appearance = 0x19,
                AdvertisingInterval = 0x1a, ManufacturerSpecificData = 0xff,
            ),
        ),
        _ => return None,
    })
}

pub(super) fn secondary(name: &str) -> Option<(Guid, *const usize)> {
    Some(match name {
        SERVICES => (
            IID_SERVICES2,
            numbers!(true, uuid;
                AlertNotification = 0x1811, CurrentTime = 0x1805, CyclingPower = 0x1818,
                DeviceInformation = 0x180a, HumanInterfaceDevice = 0x1812, ImmediateAlert = 0x1802,
                LinkLoss = 0x1803, LocationAndNavigation = 0x1819, NextDstChange = 0x1807,
                PhoneAlertStatus = 0x180e, ReferenceTimeUpdate = 0x1806, ScanParameters = 0x1813,
                TxPower = 0x1804,
            ),
        ),
        CHARACTERISTICS => (
            IID_CHARACTERISTICS2,
            numbers!(true, uuid;
                AlertCategoryId = 0x2a43, AlertCategoryIdBitMask = 0x2a42, AlertLevel = 0x2a06,
                AlertNotificationControlPoint = 0x2a44, AlertStatus = 0x2a3f, GapAppearance = 0x2a01,
                BootKeyboardInputReport = 0x2a22, BootKeyboardOutputReport = 0x2a32,
                BootMouseInputReport = 0x2a33, CurrentTime = 0x2a2b, CyclingPowerControlPoint = 0x2a66,
                CyclingPowerFeature = 0x2a65, CyclingPowerMeasurement = 0x2a63, CyclingPowerVector = 0x2a64,
                DateTime = 0x2a08, DayDateTime = 0x2a0a, DayOfWeek = 0x2a09, GapDeviceName = 0x2a00,
                DstOffset = 0x2a0d, ExactTime256 = 0x2a0c, FirmwareRevisionString = 0x2a26,
                HardwareRevisionString = 0x2a27, HidControlPoint = 0x2a4c, HidInformation = 0x2a4a,
                Ieee1107320601RegulatoryCertificationDataList = 0x2a2a, LnControlPoint = 0x2a6b,
                LnFeature = 0x2a6a, LocalTimeInformation = 0x2a0f, LocationAndSpeed = 0x2a67,
                ManufacturerNameString = 0x2a29, ModelNumberString = 0x2a24, Navigation = 0x2a68,
                NewAlert = 0x2a46, GapPeripheralPreferredConnectionParameters = 0x2a04,
                GapPeripheralPrivacyFlag = 0x2a02, PnpId = 0x2a50, PositionQuality = 0x2a69,
                ProtocolMode = 0x2a4e, GapReconnectionAddress = 0x2a03, ReferenceTimeInformation = 0x2a14,
                Report = 0x2a4d, ReportMap = 0x2a4b, RingerControlPoint = 0x2a40, RingerSetting = 0x2a41,
                ScanIntervalWindow = 0x2a4f, ScanRefresh = 0x2a31, SerialNumberString = 0x2a25,
                GattServiceChanged = 0x2a05, SoftwareRevisionString = 0x2a28,
                SupportedNewAlertCategory = 0x2a47, SupportUnreadAlertCategory = 0x2a48, SystemId = 0x2a23,
                TimeAccuracy = 0x2a12, TimeSource = 0x2a13, TimeUpdateControlPoint = 0x2a16,
                TimeUpdateState = 0x2a17, TimeWithDst = 0x2a11, TimeZone = 0x2a0e,
                TxPowerLevel = 0x2a07, UnreadAlertStatus = 0x2a45,
            ),
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot, ComPtr};

    unsafe fn get_factory(class: &str, iid: &Guid) -> ComPtr {
        let mut out = std::ptr::null_mut();
        assert_eq!(try_get_activation_factory(class, iid, &mut out), Some(S_OK));
        ComPtr::from_raw(out).unwrap()
    }

    #[test]
    fn gatt_numbers_include_hid_and_keep_versioned_interface_identity() {
        unsafe {
            for (class, first, second, slots, slots2, slot, expected) in [
                (SERVICES, IID_SERVICES, IID_SERVICES2, 9, 13, 10, 0x1812),
                (
                    CHARACTERISTICS,
                    IID_CHARACTERISTICS,
                    IID_CHARACTERISTICS2,
                    21,
                    60,
                    47,
                    0x2a4b,
                ),
            ] {
                let primary = get_factory(class, &first);
                let secondary = primary.query_interface(&second).unwrap();
                assert_eq!(
                    secondary.query_interface(&first).unwrap().as_ptr(),
                    primary.as_ptr()
                );
                let one = primary.query_interface(&IID_IUnknown).unwrap();
                let two = secondary.query_interface(&IID_IUnknown).unwrap();
                assert_eq!(one.as_ptr(), two.as_ptr());
                let mut unique = std::collections::HashSet::new();
                for (iface, count) in [(&primary, slots), (&secondary, slots2)] {
                    for index in 6..6 + count {
                        let mut bytes = [0x55u8; 18];
                        let out = bytes.as_mut_ptr().add(1).cast::<Guid>();
                        assert_eq!(com_call_slot(iface.as_ptr(), index, out as u64, 0, 0), S_OK);
                        let id = out.read_unaligned();
                        assert!(short_id(id).is_some());
                        assert!(unique.insert(id));
                        assert_eq!((bytes[0], bytes[17]), (0x55, 0x55));
                        if iface.as_ptr() == secondary.as_ptr() && index == slot {
                            assert_eq!(id, bluetooth_uuid(expected));
                        }
                    }
                }
            }
            let descriptors = get_factory(DESCRIPTORS, &IID_DESCRIPTORS);
            for (i, id) in [0x2905, 0x2900, 0x2904, 0x2901, 0x2902, 0x2903]
                .into_iter()
                .enumerate()
            {
                let mut out = Guid::default();
                assert_eq!(
                    com_call_slot(
                        descriptors.as_ptr(),
                        i + 6,
                        (&mut out as *mut Guid) as u64,
                        0,
                        0
                    ),
                    S_OK
                );
                assert_eq!(out, bluetooth_uuid(id));
            }
        }
    }

    #[test]
    fn assigned_code_properties_use_the_declared_integer_width() {
        unsafe {
            for (class, iid, width, expected) in [
                (ERRORS, IID_ERRORS, 1, (1..=17u16).collect::<Vec<_>>()),
                (FORMATS, IID_FORMATS, 1, (1..=27).collect()),
                (
                    CATEGORIES,
                    IID_CATEGORIES,
                    2,
                    (0..=18).chain([49, 50, 81]).collect(),
                ),
                (
                    SUBCATEGORIES,
                    IID_SUBCATEGORIES,
                    2,
                    vec![
                        0, 1, 1, 1, 1, 2, 1, 2, 3, 4, 5, 6, 7, 8, 1, 2, 3, 1, 2, 3, 4, 5, 1, 2, 1,
                        2, 3, 4,
                    ],
                ),
                (
                    AD_TYPES,
                    IID_AD_TYPES,
                    1,
                    vec![
                        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 18, 20, 31, 21, 22, 32, 33, 23, 24, 25, 26,
                        255,
                    ],
                ),
            ] {
                let iface = get_factory(class, &iid);
                for (i, value) in expected.into_iter().enumerate() {
                    let mut bytes = [0x55u8; 4];
                    assert_eq!(
                        com_call_slot(
                            iface.as_ptr(),
                            i + 6,
                            bytes.as_mut_ptr().add(1) as u64,
                            0,
                            0
                        ),
                        S_OK
                    );
                    assert_eq!(&bytes[1..1 + width], &value.to_le_bytes()[..width]);
                    assert!(bytes[1 + width..].iter().all(|&b| b == 0x55));
                    assert_eq!(bytes[0], 0x55);
                }
                assert_eq!(com_call_slot(iface.as_ptr(), 6, 0, 0, 0), E_POINTER);
            }
        }
    }
}
