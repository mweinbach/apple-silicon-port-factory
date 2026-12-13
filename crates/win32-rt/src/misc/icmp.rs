//! Older ICMP.DLL surface from Wine 12 dlls/icmp/icmp.spec.
//! Deliberately omit IP Helper's IPv6 and source-selecting extensions.

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// @exports IcmpCloseHandle IcmpCreateFile IcmpParseReplies IcmpSendEcho IcmpSendEcho2
// @exports do_echo_rep do_echo_req register_icmp
pub use super::iphlpapi::{
    do_echo_rep, do_echo_req, register_icmp, IcmpCloseHandle, IcmpCreateFile, IcmpParseReplies,
    IcmpSendEcho, IcmpSendEcho2,
};

#[cfg(test)]
mod tests {
    #[test]
    fn older_dll_exposes_only_the_legacy_ip_helper_subset() {
        for name in [
            "IcmpCloseHandle",
            "IcmpCreateFile",
            "IcmpParseReplies",
            "IcmpSendEcho",
            "IcmpSendEcho2",
            "do_echo_rep",
            "do_echo_req",
            "register_icmp",
        ] {
            let target = crate::lookup("iphlpapi.dll", name).unwrap();
            assert_eq!(crate::lookup("icmp.dll", name), Some(target), "{name}");
        }
        for name in [
            "Icmp6CreateFile",
            "Icmp6ParseReplies",
            "Icmp6SendEcho2",
            "IcmpSendEcho2Ex",
            "GetIpAddrTable",
        ] {
            assert_eq!(crate::lookup("icmp.dll", name), None, "{name}");
        }
    }
}
