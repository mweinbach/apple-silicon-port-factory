//! Supplemental Win64 guests for the Wine ordinal and PE data pass.
//! Each guest runs with its own temporary drive in both translation modes.

macro_rules! guest {
    ($dir:ident, $name:ident $(, $lib:literal)*) => {
        #[test]
        fn $name() {
            super::super::run_core_guest(
                stringify!($name),
                include_str!(concat!(stringify!($dir), "/", stringify!($name), ".c")),
                &[$($lib),*],
            );
        }
    };
}

mod providers {
    #[test]
    fn zero_removable() {
        use super::super::*;
        let tmp = TempDir::new("zero_removable");
        write_guest_header(tmp.path());
        std::fs::create_dir(tmp.path().join("removable")).unwrap();
        let exe = compile_c_guest(&find_zig().unwrap(), tmp.path(), "zero_removable",
            include_str!("providers/zero_removable.c"), &[]);
        run_guest_both_modes("zero_removable", &exe, tmp.path(), &["PASS zero_removable"], TIMEOUT);
    }

    guest!(providers, zero_appcache);
    guest!(providers, zero_appcompat);
    guest!(providers, zero_apphelp_retail);
    guest!(providers, zero_auditpolicy);
    guest!(providers, zero_backtraces);
    guest!(providers, zero_browserstats);
    guest!(providers, zero_cache);
    guest!(providers, zero_clipmeta);
    guest!(providers, zero_clrmore);
    guest!(providers, zero_clrlegacy);
    guest!(providers, zero_composition);
    guest!(providers, zero_combase_retail);
    guest!(providers, zero_corelayout);
    guest!(providers, zero_console);
    guest!(providers, zero_counters);
    guest!(providers, zero_countersign);
    guest!(providers, zero_cred);
    guest!(providers, zero_credprotect);
    guest!(providers, zero_cryptmore);
    guest!(providers, zero_domaincred);
    guest!(providers, zero_d3dxmore);
    guest!(providers, zero_dconn);
    guest!(providers, zero_clock650);
    guest!(providers, zero_transport651);
    guest!(providers, zero_dwm659);
    guest!(providers, zero_redirect660);
    guest!(providers, zero_dbgout);
    guest!(providers, zero_dfsmore);
    guest!(providers, zero_dispconfig);
    guest!(providers, zero_dns);
    guest!(providers, zero_dnsapi_retail);
    guest!(providers, zero_cryptui_retail);
    guest!(providers, zero_dhcpcsvc_retail);
    guest!(providers, zero_dwmextra);
    guest!(providers, zero_dwmapi_retail, "user32");
    guest!(providers, zero_ese);
    guest!(providers, zero_eventmore);
    guest!(providers, zero_queueport);
    guest!(providers, zero_shellnotify, "user32");
    guest!(providers, zero_shell_raw);
    guest!(providers, zero_evtmore);
    guest!(providers, zero_faultrep);
    guest!(providers, zero_gdimore);
    guest!(providers, zero_gdi32_retail, "gdi32");
    guest!(providers, zero_heapext);
    guest!(providers, zero_heap_usage);
    guest!(providers, zero_ime);
    guest!(providers, zero_inputmore);
    guest!(providers, zero_ipmore);
    guest!(providers, zero_ipmut);
    guest!(providers, zero_iphlpapi_retail);
    guest!(providers, zero_inetcomm_retail);
    guest!(providers, zero_inimap, "advapi32");
    guest!(providers, zero_kmt);
    guest!(providers, zero_kmt_device);
    guest!(providers, zero_kmtpresent);
    guest!(providers, zero_kmtswap);
    guest!(providers, zero_kmtva);
    guest!(providers, zero_lsaaccounts);
    guest!(providers, zero_lsa_sidmap);
    guest!(providers, zero_sddlmore);
    guest!(providers, zero_svc_local);
    guest!(providers, zero_mail);
    guest!(providers, zero_manifest_prober);
    guest!(providers, zero_mcast);
    guest!(providers, zero_lsasecrets);
    guest!(providers, zero_lsatrust);
    guest!(providers, zero_media);
    guest!(providers, zero_mfplat_retail);
    guest!(providers, zero_mprmore);
    guest!(providers, zero_mpr_retail);
    guest!(providers, zero_imm32_retail);
    guest!(providers, zero_propsys_retail);
    guest!(providers, zero_msi_retail);
    guest!(providers, zero_nsi_retail);
    guest!(providers, zero_odbc32_retail);
    guest!(providers, zero_ktmw32_retail);
    guest!(providers, zero_wintrust_retail);
    guest!(providers, zero_sspicli_retail);
    guest!(providers, zero_target550);
    guest!(providers, zero_call553);
    guest!(providers, zero_ex2568);
    guest!(providers, zero_comdlg32_retail);
    guest!(providers, zero_cryptnet_retail);
    guest!(providers, zero_urlmon_retail);
    guest!(providers, zero_ninput_retail);
    guest!(providers, zero_rstrtmgr_retail);
    guest!(providers, zero_cfgmgr32_retail);
    guest!(providers, zero_coml2_retail);
    guest!(providers, zero_msctf_retail);
    guest!(providers, zero_tbs_retail);
    guest!(providers, zero_tbs611, "advapi32");
    guest!(providers, zero_odbccp32_retail);
    guest!(providers, zero_evr_retail);
    guest!(providers, zero_sfc_os_retail);
    guest!(providers, zero_gdiplus_retail, "gdi32");
    guest!(providers, zero_kernel32_50);
    guest!(providers, zero_ole32_50);
    guest!(providers, zero_storage_policy);
    guest!(providers, zero_storage_sort);
    guest!(providers, zero_snmpapi_51);
    guest!(providers, zero_ncrypt_50);
    guest!(providers, zero_crypt32_50);
    guest!(providers, zero_sechost_50);
    guest!(providers, zero_rpcrt4_50);
    guest!(providers, zero_kernelbase_50);
    guest!(providers, zero_storage_cached);
    guest!(providers, zero_storage_choice);
    guest!(providers, zero_storage_links);
    guest!(providers, zero_storage_recent, "user32");
    guest!(providers, zero_ddraw_51);
    guest!(providers, zero_dbghelp_51);
    guest!(providers, zero_cryptdll_51);
    guest!(providers, zero_wevtapi_51);
    guest!(providers, zero_windows_networking_retail);
    guest!(providers, zero_msvcp);
    guest!(providers, zero_ncryptdesc);
    guest!(providers, zero_ncryptssl);
    guest!(providers, zero_netbios);
    guest!(providers, zero_netlists);
    guest!(providers, zero_netlog);
    guest!(providers, zero_netparams);
    guest!(providers, zero_netsecurity);
    guest!(providers, zero_nettrust);
    guest!(providers, zero_putunicode);
    guest!(providers, zero_rimquery);
    guest!(providers, zero_nlsmore);
    guest!(providers, zero_ntuser);
    guest!(providers, zero_odbcmore);
    guest!(providers, zero_olewire);
    guest!(providers, zero_pdh_retail);
    guest!(providers, zero_propertysets);
    guest!(providers, zero_propstore);
    guest!(providers, zero_reader);
    guest!(providers, zero_rpl);
    guest!(providers, zero_rxlocal);
    guest!(providers, zero_setup);
    guest!(providers, zero_setupapi_retail);
    guest!(providers, zero_shell32_retail);
    guest!(providers, zero_shlwapi_retail);
    guest!(providers, zero_uxtheme_retail);
    guest!(providers, zero_mscms_retail);
    guest!(providers, zero_shcoreextra);
    guest!(providers, zero_shcore_private, "user32");
    guest!(providers, zero_apphelp_attrs);
    guest!(providers, zero_shdocmore);
    guest!(providers, zero_slmeta);
    guest!(providers, zero_storage_items);
    guest!(providers, zero_storage_conditions);
    guest!(providers, zero_storage_arrays);
    guest!(providers, zero_storage_files);
    guest!(providers, zero_storage_properties);
    guest!(providers, zero_storage_path);
    guest!(providers, zero_shdocvw_retail, "user32");
    guest!(providers, zero_shdocvw_browser, "advapi32");
    guest!(providers, zero_smbcheck);
    guest!(providers, zero_svcmore);
    guest!(providers, zero_themepack);
    guest!(providers, zero_usermore);
    guest!(providers, zero_u_scale);
    guest!(providers, zero_u_enum);
    guest!(providers, zero_u_focus);
    guest!(providers, zero_wincom);
    guest!(providers, zero_wer_retail);
    guest!(providers, zero_wer52);
    guest!(providers, zero_com52);
    guest!(providers, zero_sdb52);
    guest!(providers, zero_ese53);
    guest!(providers, zero_windows52);
    guest!(providers, zero_shortcuts53);
    guest!(providers, zero_addrmf54);
    guest!(providers, zero_bt53);
    guest!(providers, zero_names52);
    guest!(providers, zero_lib58);
    guest!(providers, zero_sc54);
    guest!(providers, zero_clr54);
    guest!(providers, zero_addr54);
    guest!(providers, zero_var54);
    guest!(providers, zero_scale54);
    guest!(providers, zero_streams54);
    guest!(providers, zero_audio53);
    guest!(providers, zero_visual53);
    guest!(providers, zero_kmt52);
    guest!(providers, zero_cleanup58);
    guest!(providers, zero_spp58);
    guest!(providers, zero_clr53);
    guest!(providers, zero_mail54);
    guest!(providers, zero_dcomp52);
    guest!(providers, zero_store58);
    guest!(providers, zero_rpc58);
    guest!(providers, zero_compat65);
    guest!(providers, zero_dpi63);
    guest!(providers, zero_items63);
    guest!(providers, zero_sdp63);
    guest!(providers, zero_srv65);
    guest!(providers, zero_ess65);
    guest!(providers, zero_gdi66);
    guest!(providers, zero_cursor66);
    guest!(providers, zero_proc68);
    guest!(providers, zero_frame68);
    guest!(providers, zero_min68);
    guest!(providers, zero_user66);
    guest!(providers, zero_mag68);
    guest!(providers, zero_sink68);
    guest!(providers, zero_id71);
    guest!(providers, zero_rim71);
    guest!(providers, zero_legacy65);
    guest!(providers, zero_local71);
    guest!(providers, zero_hot71);
    guest!(providers, zero_notify71);
    guest!(providers, zero_text71);
    guest!(providers, zero_theme71);
    guest!(providers, zero_touch73);
    guest!(providers, zero_menu73);
    guest!(providers, zero_mode73);
    guest!(providers, zero_font73);
    guest!(providers, zero_fx65);
    guest!(providers, zero_effect647);
    guest!(providers, zero_surf74);
    guest!(providers, zero_kstats74);
    guest!(providers, zero_xml73);
    guest!(providers, zero_media73);
    guest!(providers, zero_display74);
    guest!(providers, zero_links75);
    guest!(providers, zero_stack75);
    guest!(providers, zero_pool75);
    guest!(providers, zero_legacy75);
    guest!(providers, zero_gesture86);
    guest!(providers, zero_kbd86);
    guest!(providers, zero_nls86);
    guest!(providers, zero_target86);
    guest!(providers, zero_visual86);
    guest!(providers, zero_perm86);
    guest!(providers, zero_paths75);
    guest!(providers, zero_perf75);
    guest!(providers, zero_set94);
    guest!(providers, zero_igmp655);
    guest!(providers, zero_routes655);
    guest!(providers, zero_lang94);
    guest!(providers, zero_search94);
    guest!(providers, zero_url94);
    guest!(providers, zero_work94);
    guest!(providers, zero_dns98);
    guest!(providers, zero_ole98);
    guest!(providers, zero_she98);
    guest!(providers, zero_cache102);
    guest!(providers, zero_space102);
    guest!(providers, zero_collect102);
    guest!(providers, zero_sdb98);
    guest!(providers, zero_txt98);
    guest!(providers, zero_layer102);
    guest!(providers, zero_unk98);
    guest!(providers, zero_ord102);
    guest!(providers, zero_capi102);
    guest!(providers, zero_policy107);
    guest!(providers, zero_names107);
    guest!(providers, zero_sta98, "user32", "advapi32");
    guest!(providers, zero_event107);
    guest!(providers, zero_ico98);
    guest!(providers, zero_ie107);
    guest!(providers, zero_dev110);
    guest!(providers, zero_flip110);
    guest!(providers, zero_comwin110);
    guest!(providers, zero_svc110);
    guest!(providers, zero_mp110);
    guest!(providers, zero_audio110);
    guest!(providers, zero_tgl110);
    guest!(providers, zero_scache110);
    guest!(providers, zero_rpc110);
    guest!(providers, zero_update115);
    guest!(providers, zero_mru115);
    guest!(providers, zero_notify115);
    guest!(providers, zero_client115);
    guest!(providers, zero_mime115);
    guest!(providers, zero_reg115);
    guest!(providers, zero_host115);
    guest!(providers, zero_wer110);
    guest!(providers, zero_mip115);
    guest!(providers, zero_cross124);
    guest!(providers, zero_site124);
    guest!(providers, zero_event124);
    guest!(providers, zero_objref124);
    guest!(providers, zero_shlink124);
    guest!(providers, zero_files124);
    guest!(providers, zero_plugin124);
    guest!(providers, zero_batch132);
    guest!(providers, zero_mapi132);
    guest!(providers, zero_cache132);
    guest!(providers, zero_dwm132);
    guest!(providers, zero_dlg132);
    guest!(providers, zero_inet132);
    guest!(providers, zero_nexus597, "advapi32");
    guest!(providers, zero_ndr132);
    guest!(providers, zero_zone137);
    guest!(providers, zero_change137);
    guest!(providers, zero_install137);
    guest!(providers, zero_lib137);
    guest!(providers, zero_factory137);
    guest!(providers, zero_evt137);
    guest!(providers, zero_exec140);
    guest!(providers, zero_d3d140);
    guest!(providers, zero_verbs137);
    guest!(providers, zero_mui150);
    guest!(providers, zero_com150);
    guest!(providers, zero_mr150);
    guest!(providers, zero_flip152);
    guest!(providers, zero_audio150);
    guest!(providers, zero_wait152);
    guest!(providers, zero_setup150);
    guest!(providers, zero_runonce153);
    guest!(providers, zero_mini153);
    guest!(providers, zero_target157);
    guest!(providers, zero_icu152);
    guest!(providers, zero_odbc157);
    guest!(providers, zero_scale157);
    guest!(providers, zero_bem163);
    guest!(providers, zero_props163);
    guest!(providers, zero_text166);
    guest!(providers, zero_info170);
    guest!(providers, zero_param168);
    guest!(providers, zero_reduction168);
    guest!(providers, zero_prop171);
    guest!(providers, zero_persist171);
    guest!(providers, zero_cap171);
    guest!(providers, zero_ctx171);
    guest!(providers, zero_auth175);
    guest!(providers, zero_evt175);
    guest!(providers, zero_notify175);
    guest!(providers, zero_pen175);
    guest!(providers, zero_vid175);
    guest!(providers, zero_wmi182);
    guest!(providers, zero_status182);
    #[test]
    fn zero_shim182() {
        use super::super::*;
        let tmp = TempDir::new("zero_shim182");
        write_guest_header(tmp.path());
        let exe = compile_c_guest(&find_zig().unwrap(), tmp.path(), "zero_shim182",
            include_str!("providers/zero_shim182.c"), &[]);
        // The void cache dump export must emit both chains, not just return.
        run_guest_both_modes("zero_shim182", &exe, tmp.path(), &[
            "PASS zero_shim182", "HashDump", "[   0,    1] apphelp.dll.",
            "[   1,    0] C:\\Windows\\System32.",
        ], TIMEOUT);
    }
    guest!(providers, zero_mf182);
    guest!(providers, zero_sqlite187);
    guest!(providers, zero_werr187);
    guest!(providers, zero_msg187);
    guest!(providers, zero_luid187);
    guest!(providers, zero_colors187);
    guest!(providers, zero_light187);
    guest!(providers, zero_radio196);
    guest!(providers, zero_url196);
    guest!(providers, zero_ramp196);
    guest!(providers, zero_shell196);
    guest!(providers, zero_app196);
    guest!(providers, zero_omi196);
    guest!(providers, zero_offline200);
    guest!(providers, zero_undo200);
    guest!(providers, zero_mountmgr);
    guest!(providers, zero_bt207);
    guest!(providers, zero_ndu207);
    guest!(providers, zero_asf207);
    guest!(providers, zero_dcom207);
    guest!(providers, zero_pf207);
    guest!(providers, zero_confirm213);
    guest!(providers, zero_icon213);
    guest!(providers, zero_assoc213);
    guest!(providers, zero_links213);
    guest!(providers, zero_protect215);
    guest!(providers, zero_nsi215);
    guest!(providers, zero_date226);
    guest!(providers, zero_element226);
    guest!(providers, zero_filter226);
    guest!(providers, zero_views226);
    guest!(providers, zero_nls238);
    guest!(providers, zero_nsc234);
    guest!(providers, zero_cache238);
    guest!(providers, zero_list244);
    guest!(providers, zero_parser256, "oleaut32");
    guest!(providers, zero_behavior256);
    guest!(providers, zero_transfer256);
    guest!(providers, zero_select_device);
    guest!(providers, zero_oemdisk269);
    guest!(providers, zero_cache269);
    guest!(providers, zero_http269);
    guest!(providers, zero_details270);
    guest!(providers, zero_schedule269);
    guest!(providers, zero_removal272);
    guest!(providers, zero_gamma272);
    guest!(providers, zero_feature272);
    guest!(providers, zero_ca270);
    guest!(providers, zero_ctl270);
    guest!(providers, zero_archive271);
    guest!(providers, zero_queue271);
    guest!(providers, zero_flags273);
    guest!(providers, zero_confirm273);
    guest!(providers, zero_oem275);
    guest!(providers, zero_transform275);
    guest!(providers, zero_deleted278);
    guest!(providers, zero_accent283, "user32", "gdi32");
    guest!(providers, zero_bitmap282, "user32", "gdi32");
    guest!(providers, zero_trigger283);
    guest!(providers, zero_groups282, "user32");
    guest!(providers, zero_iam286, "user32");
    guest!(providers, zero_path285, "user32", "comctl32");
    guest!(providers, zero_share286);
    guest!(providers, zero_policy286, "user32");
    guest!(providers, zero_mmdev285);
    guest!(providers, zero_sheet288, "user32", "comctl32");
    guest!(providers, zero_filter292, "user32");
    guest!(providers, zero_shell286, "user32");
    guest!(providers, zero_help291, "user32");
    guest!(providers, zero_mgr290, "user32");
    guest!(providers, zero_addr285);
    guest!(providers, zero_shdoc290, "user32");
    guest!(providers, zero_suppress293, "user32");
    guest!(providers, zero_install294);
    guest!(providers, zero_moves294, "user32");
    guest!(providers, zero_position294, "user32");
    guest!(providers, zero_palm294, "user32");
    guest!(providers, zero_con294, "user32");
    guest!(providers, zero_arrange294, "user32");
    guest!(providers, zero_tsf295, "user32", "ole32");
    guest!(providers, zero_glocal296);
    guest!(providers, zero_visual297, "user32", "gdi32");
    guest!(providers, zero_glass297, "user32");
    guest!(providers, zero_shared296);
    guest!(providers, zero_auto296, "user32");
    guest!(providers, zero_desktop298, "user32", "gdi32");
    guest!(providers, zero_act298, "user32");
    guest!(providers, zero_async298, "user32");
    guest!(providers, zero_focus301, "user32");
    guest!(providers, zero_ptp298, "user32", "advapi32");
    guest!(providers, zero_target301, "user32");
    guest!(providers, zero_pkg301);
    guest!(providers, zero_ord307, "user32", "gdi32");
    guest!(providers, zero_transition301, "user32", "gdi32");
    guest!(providers, zero_attachments307, "user32", "ole32");
    guest!(providers, zero_bind309);
    guest!(providers, zero_surface660);
    guest!(providers, zero_xml661);
    guest!(providers, zero_rowset662);
    guest!(providers, zero_budget663);
    guest!(providers, zero_realization664);
    guest!(providers, zero_sink668);
    guest!(providers, zero_capture668);
    guest!(providers, zero_delivery677);
    guest!(providers, zero_generic309, "user32");
    guest!(providers, zero_compat314, "advapi32");
    guest!(providers, zero_props315);
    guest!(providers, zero_prop315, "user32");
    guest!(providers, zero_delegate316, "user32");
    guest!(providers, zero_properties320);
    guest!(providers, zero_dial319, "user32");
    guest!(providers, zero_feature323, "user32");
    guest!(providers, zero_rotation324, "user32");
    guest!(providers, zero_interaction333, "user32");
    guest!(providers, zero_ink323, "user32");
    guest!(providers, zero_wait325);
    guest!(providers, zero_transports326);
    guest!(providers, zero_ras629, "ole32", "user32", "rasapi32");
    guest!(providers, zero_desktop325, "user32");
    guest!(providers, zero_clr_functions343);
    guest!(providers, zero_clr_flag343);
    guest!(providers, zero_clr_slot343);
    guest!(providers, zero_engine558);
    guest!(providers, zero_heap646);
    guest!(providers, zero_shadow562);
    guest!(providers, zero_zap573, "advapi32");
    guest!(providers, zero_worker593);
    guest!(providers, zero_axl608, "crypt32");
    guest!(providers, zero_send339);
    guest!(providers, zero_dx_bitmap344);
    guest!(providers, zero_trust339);
    guest!(providers, zero_processor347);
    guest!(providers, zero_ccd346);
    guest!(providers, zero_ansi355);
    guest!(providers, zero_address351);
    guest!(providers, zero_zones356);
    guest!(providers, zero_query358, "user32");
    guest!(providers, zero_core359, "user32");
    guest!(providers, zero_eudc369, "user32", "gdi32", "advapi32");
    guest!(providers, zero_init369);
    // The first runtime bind consumes LockClrVersion. Exercise each entry
    // as the first caller in a separate process.
    macro_rules! first_bind {
        ($name:ident, $entry:literal) => {
            #[test]
            fn $name() {
                super::super::run_core_guest(
                    stringify!($name),
                    concat!(
                        "#define FIRST ", $entry, "\n#define TEST_NAME \"", stringify!($name), "\"\n",
                        include_str!("providers/zero_bind623.c")
                    ),
                    &[],
                );
            }
        };
    }
    first_bind!(zero_bind623_auto, 19);
    first_bind!(zero_bind623_update, 20);
    first_bind!(zero_bind623_compile, 0);
    first_bind!(zero_bind623_retired, 1);
    guest!(providers, zero_contexts369);
    guest!(providers, zero_block369, "user32");
    guest!(providers, zero_regasm372, "advapi32");
    guest!(providers, zero_store372);
    guest!(providers, zero_property374, "user32");
    guest!(providers, zero_cuas376);
    guest!(providers, zero_caps376);
    guest!(providers, zero_migrate376, "user32");
    guest!(providers, zero_edgy376, "user32");
    guest!(providers, zero_notify383);
    guest!(providers, zero_cache383);
    guest!(providers, zero_dfshim381);
    guest!(providers, zero_state381);
    guest!(providers, zero_menu384);
    guest!(providers, zero_dupl384);
    guest!(providers, zero_cursor672);
    guest!(providers, zero_software674);
    guest!(providers, zero_vblank675);
    guest!(providers, zero_stereo682);
    guest!(providers, zero_manager682);
    guest!(providers, zero_locale387);
    guest!(providers, zero_scn389, "user32");
    guest!(providers, zero_cpl390);
    guest!(providers, zero_drive391, "user32");
    guest!(providers, zero_profile614, "user32");
    guest!(providers, zero_reconnect614, "user32");
    guest!(providers, zero_broadcast615, "user32", "advapi32");
    guest!(providers, zero_threaded615, "user32");
    guest!(providers, zero_config394);
    guest!(providers, zero_input397);
    guest!(providers, zero_rect398);
    guest!(providers, zero_purge399);
    guest!(providers, zero_redir400, "user32");
    guest!(providers, zero_mag400);
    guest!(providers, zero_band401);
    guest!(providers, zero_cache401);
    guest!(providers, zero_activate402);
    guest!(providers, zero_send405, "user32");
    guest!(providers, zero_prefix406);
    guest!(providers, zero_find407);
    guest!(providers, zero_msg408, "user32");
    guest!(providers, zero_filter410, "user32");
    guest!(providers, zero_ccd410);
    guest!(providers, zero_sprite410);
    guest!(providers, zero_dest411);
    guest!(providers, zero_placeholder415);
    guest!(providers, zero_cookie420);
    guest!(providers, zero_flick422);
    guest!(providers, zero_story424);
    guest!(providers, zero_tab564, "user32");
    guest!(providers, zero_theme563, "user32");
    guest!(providers, zero_capture426, "user32");
    guest!(providers, zero_sta428);
    guest!(providers, zero_help434);
    guest!(providers, zero_webview439, "advapi32");
    guest!(providers, zero_folder438);
    guest!(providers, zero_browsedde438);
    guest!(providers, zero_drag438);
    guest!(providers, zero_splash438);
    guest!(providers, zero_idle439);
    guest!(providers, zero_pack439);
    guest!(providers, zero_nsc440);
    guest!(providers, zero_cache440);
    guest!(providers, zero_playlist440);
    guest!(providers, zero_lang447);
    guest!(providers, zero_keys448);
    guest!(providers, zero_assoc450);
    guest!(providers, zero_reset450);
    guest!(providers, zero_upsell450);
    guest!(providers, zero_prompt450);
    guest!(providers, zero_ptp434, "user32", "advapi32");
    guest!(providers, zero_container453);
    guest!(providers, zero_xfer458);
    guest!(providers, zero_verifier457);
    guest!(providers, zero_fault460);
    guest!(providers, zero_recovery466);
    guest!(providers, zero_response622, "httpapi", "advapi32");
    guest!(providers, zero_submit627, "advapi32");
    guest!(providers, zero_client469);
    guest!(providers, zero_catalog469);
    guest!(providers, zero_sassoc469);
    guest!(providers, zero_flip472);
    guest!(providers, zero_factory485);
    guest!(providers, zero_factory598, "ole32");
    guest!(providers, zero_wizard604);
    guest!(providers, zero_notice603, "user32");
    guest!(providers, zero_agg477);
    guest!(providers, zero_ext485);
    guest!(providers, zero_profile498);
    guest!(providers, zero_surrogate500);
    guest!(providers, zero_children485);
    guest!(providers, zero_dispmgr496);
    guest!(providers, zero_boost489);
    guest!(providers, zero_cit505, "user32");
    guest!(providers, zero_calendar507);
    guest!(providers, zero_named511);
    guest!(providers, zero_parse514);
    guest!(providers, zero_target515);
    guest!(providers, zero_meta516);
    guest!(providers, zero_ctrl513, "user32");
    guest!(providers, zero_projection516, "user32");
    guest!(providers, zero_sysmenu521, "user32");
    guest!(providers, zero_class573, "user32");
    guest!(providers, zero_unload574, "user32");
    guest!(providers, zero_cleanup580, "user32");
    guest!(providers, zero_passive582);
    guest!(providers, zero_minuser585);
    guest!(providers, zero_best573);
    guest!(providers, zero_find574);
    guest!(providers, zero_map575);
    guest!(providers, zero_trace522, "advapi32", "ole32");
    guest!(providers, zero_mixed635);
    guest!(providers, zero_exempt636, "advapi32");
    guest!(providers, zero_autodial638);
    guest!(providers, zero_jet642);
    guest!(providers, zero_seq523);
    guest!(providers, zero_pmp530);
    guest!(providers, zero_platform533);
    guest!(providers, zero_csr536);
    guest!(providers, zero_sync538);
    guest!(providers, zero_library539, "advapi32");
    guest!(providers, zero_shellclip540, "user32");
    guest!(providers, zero_account543, "advapi32");
    guest!(providers, zero_material544, "user32", "advapi32");
    guest!(providers, zero_wall549);
    guest!(providers, zero_color489);
    guest!(providers, zero_stats460);
    guest!(providers, zero_ink461);
    guest!(providers, zero_effect463);
    guest!(providers, zero_imm463);
    #[test]
    fn zero_natural410() {
        use super::super::*;
        let tmp = TempDir::new("zero_natural410");
        write_guest_header(tmp.path());
        let zig = find_zig().unwrap();
        for (stem, src) in [
            ("zero_natural410_handler", include_str!("providers/zero_natural410_handler.c")),
            ("zero_natural410_alt", include_str!("providers/zero_natural410_alt.c")),
            ("zero_natural410_noexport", include_str!("providers/zero_natural410_noexport.c")),
        ] {
            let input = tmp.path().join(format!("{stem}.c"));
            std::fs::write(&input, src).unwrap();
            let output = std::process::Command::new(&zig)
                .args(["cc", "-target", "x86_64-windows-gnu", "-O2", "-shared", "-Wall", "-Wextra"])
                .arg(input).arg("-o").arg(tmp.path().join(format!("{stem}.dll")))
                .env("ZIG_LOCAL_CACHE_DIR", tmp.path().join("zig-cache"))
                .output().unwrap();
            assert!(output.status.success(), "{stem}: {}", String::from_utf8_lossy(&output.stderr));
        }
        let exe = compile_c_guest(&zig, tmp.path(), "zero_natural410",
            include_str!("providers/zero_natural410.c"), &[]);
        // Registration caches misses for the entire process. Start a fresh
        // runner and drive per case, using the executable name as selector.
        for case in ["zero_natural410", "sys32_only", "missing_reg", "noexport_dll", "lazy_defproc"] {
            let dir = tmp.path().join(case);
            std::fs::create_dir(&dir).unwrap();
            let image = dir.join(format!("{case}.exe"));
            std::fs::copy(&exe, &image).unwrap();
            for suffix in ["handler", "alt", "noexport"] {
                let name = format!("zero_natural410_{suffix}.dll");
                std::fs::copy(tmp.path().join(&name), dir.join(&name)).unwrap();
            }
            run_guest_both_modes(case, &image, &dir, &["PASS zero_natural410"], TIMEOUT);
        }
    }
    #[test]
    fn zero_trace403() {
        use super::super::*;
        let tmp = TempDir::new("zero_trace403");
        write_guest_header(tmp.path());
        let exe = compile_c_guest(&find_zig().unwrap(), tmp.path(), "zero_trace403",
            include_str!("providers/zero_trace403.c"), &[]);
        run_guest_both_modes("zero_trace403", &exe, tmp.path(), &[
            "audio403=left/right/0000007b/4294967297 1.25",
            "slots403=01234567890123456end", "PASS zero_trace403",
        ], TIMEOUT);
    }
    guest!(providers, zero_wkstats);
    guest!(providers, zero_winddi, "gdi32");
    guest!(providers, zero_wininetmore);
    guest!(providers, zero_windowstation);
    guest!(providers, zero_winsta_retail);
    guest!(providers, zero_storage_globals, "user32");
    guest!(providers, zero_wndmore);
    guest!(providers, zero_wndactions);
    guest!(providers, next_gdi, "gdi32");
    guest!(providers, next_ifnames);
    guest!(providers, next_mime);
    guest!(providers, next_netconfig);
    guest!(providers, next_propnames);
    guest!(providers, next_webdav);
    guest!(providers, clr);
    guest!(providers, com);
    guest!(providers, compat);
    guest!(providers, composition_local);
    guest!(providers, counters);
    guest!(providers, crypto);
    guest!(providers, d3dx);
    guest!(providers, data);
    guest!(providers, database);
    guest!(providers, desktop);
    guest!(providers, devices);
    guest!(providers, dns);
    guest!(providers, gdi_objects, "gdi32");
    guest!(providers, graphics);
    guest!(providers, input);
    guest!(providers, interfaces);
    guest!(providers, internet);
    guest!(providers, kernel);
    guest!(providers, legacy_checks);
    guest!(providers, mail);
    guest!(providers, media);
    guest!(providers, netconfig);
    guest!(providers, network);
    guest!(providers, nt);
    guest!(providers, ntgdi);
    guest!(providers, ntgpu);
    guest!(providers, ntuser_a);
    guest!(providers, ntuser_b);
    guest!(providers, powercfg);
    guest!(providers, properties);
    guest!(providers, replstate);
    guest!(providers, rpc);
    guest!(providers, rxact);
    guest!(providers, services);
    guest!(providers, sessions);
    guest!(providers, setup);
    guest!(providers, shell);
    guest!(providers, storage);
    guest!(providers, transactions);
    guest!(providers, wndops, "gdi32");
}

mod aux {
    guest!(aux, aux_bind);
    guest!(aux, aux_dbghelp);
    guest!(aux, aux_integrity);
    guest!(aux, aux_inventory);
    guest!(aux, aux_managed);
    guest!(aux, aux_pe32);
    guest!(aux, aux_rebase);
    guest!(aux, aux_slc);
    guest!(aux, aux_store);
    guest!(aux, aux_symbols);
    guest!(aux, aux_unwind);
    guest!(aux, aux_vss);
}

mod clr {
    guest!(clr, clr_debug);
    guest!(clr, clr_factories);
    guest!(clr, clr_geometry);
    guest!(clr, clr_hosting);
    guest!(clr, clr_managed);
    guest!(clr, clr_messages);
    guest!(clr, clr_metadata);
    guest!(clr, clr_mixed);
    guest!(clr, clr_projection);
    guest!(clr, clr_strongname);
}

mod com {
    guest!(com, com_activation);
    guest!(com, com_aggregate);
    guest!(com, com_buffer);
    guest!(com, com_cancel);
    guest!(com, com_context);
    guest!(com, com_delegate);
    guest!(com, com_emf);
    guest!(com, com_errors);
    guest!(com, com_irot);
    guest!(com, com_propertyset);
    guest!(com, com_proxy);
    guest!(com, com_registration);
    guest!(com, com_uia_cache);
    guest!(com, com_uia_patterns);
    guest!(com, com_uia_text);
    guest!(com, com_winrt_wire);
}

mod cpp {
    guest!(cpp, cpp_agents);
    guest!(cpp, cpp_currency);
    guest!(cpp, cpp_doraise);
    guest!(cpp, cpp_early_math);
    guest!(cpp, cpp_extended);
    guest!(cpp, cpp_facet_abi);
    guest!(cpp, cpp_filesystem);
    guest!(cpp, cpp_float_fields);
    guest!(cpp, cpp_money_io);
    guest!(cpp, cpp_tr1);
    guest!(cpp, cpp_tss);
    guest!(cpp, cpp_vc6_numbers);
    guest!(cpp, cpp_wrapup);
}

mod crt {
    guest!(crt, crt_agent_status);
    guest!(crt, crt_cancellation);
    guest!(crt, crt_concrt_trace);
    guest!(crt, crt_legacy_heap);
    guest!(crt, crt_ptd);
    guest!(crt, crt_resource_manager);
    guest!(crt, crt_store_thread);
    guest!(crt, crt_task_group);
    guest!(crt, crt_ucrt_positional);
    guest!(crt, crt_unwind);
}

mod crypto {
    guest!(crypto, crypto_cert);
    guest!(crypto, crypto_cms);
    guest!(crypto, crypto_identity);
    guest!(crypto, crypto_kdf);
    guest!(crypto, crypto_local);
    guest!(crypto, crypto_lookup);
    guest!(crypto, crypto_oid);
    guest!(crypto, crypto_pfx);
    guest!(crypto, crypto_runtime);
    guest!(crypto, crypto_sign);
}

mod d3dx10 {
    guest!(d3dx10, d3dx10_compress);
    guest!(d3dx10, d3dx10_core);
    guest!(d3dx10, d3dx10_effect);
    guest!(d3dx10, d3dx10_font_sprite);
    guest!(d3dx10, d3dx10_linker);
    guest!(d3dx10, d3dx10_processors);
    guest!(d3dx10, d3dx10_trace);
    guest!(d3dx10, d3dx10_versions);
}

mod d3dx9 {
    guest!(d3dx9, d3dx9_draw);
    guest!(d3dx9, d3dx9_effect);
    guest!(d3dx9, d3dx9_font_mesh);
    guest!(d3dx9, d3dx9_progressive_mesh);
    guest!(d3dx9, d3dx9_prt_compression);
    guest!(d3dx9, d3dx9_save_linker);
    guest!(d3dx9, d3dx9_texture_shader);
    guest!(d3dx9, d3dx9_uv_atlas);
}

mod data {
    guest!(data, data_esent_callbacks);
    guest!(data, data_esent_rows);
    guest!(data, data_esent_schema);
    guest!(data, data_mapi_mailbox);
    guest!(data, data_mapi_message);
    guest!(data, data_mapi_rtf);
    guest!(data, data_mapi_table);
    guest!(data, data_mapi_tnef);
    guest!(data, data_sqlite_extensions);
    guest!(data, data_sqlite_vfs);
    guest!(data, data_winemapi);
}

mod exception {
    guest!(exception, exception_gdi_path);
    guest!(exception, exception_gdi_state);
    guest!(exception, exception_gdi_surface);
    guest!(exception, exception_wine_stub);
}

mod filemenu {
    guest!(filemenu, filemenu_folders);
    guest!(filemenu, filemenu_rows);
}

mod gdiplus {
    guest!(gdiplus, gdiplus_emf);
    guest!(gdiplus, gdiplus_emf_play);
    guest!(gdiplus, gdiplus_icm_queue);
    guest!(gdiplus, gdiplus_local_gdi);
    guest!(gdiplus, gdiplus_palette_data);
    guest!(gdiplus, gdiplus_record_print);
    guest!(gdiplus, gdiplus_server_metafile);
    guest!(gdiplus, gdiplus_wcs);
}

mod installer {
    guest!(installer, installer_advertise);
    guest!(installer, installer_cabinet);
    guest!(installer, installer_maintenance);
    guest!(installer, installer_message);
    guest!(installer, installer_remote);
    guest!(installer, installer_servicing);
    guest!(installer, installer_transaction);
}

mod internet {
    guest!(internet, internet_cache_callbacks);
    guest!(internet, internet_cache_containers);
    guest!(internet, internet_connections);
    guest!(internet, internet_file_services);
    guest!(internet, internet_proxy_settings);
    guest!(internet, internet_security_info);
    guest!(internet, internet_shell_windows);
    guest!(internet, internet_urlmon_slots);
    guest!(internet, internet_urlmon_software);
    guest!(internet, internet_websocket);
}

mod kernel {
    guest!(kernel, kernel_extra_local);
    guest!(kernel, kernel_dos_and_pty);
    guest!(kernel, kernel_legacy_state);
    guest!(kernel, kernel_nls_tokens);
    guest!(kernel, kernel_port_config);
    guest!(kernel, kernel_power_requests);
    guest!(kernel, kernel_psapi_ordinals);
    guest!(kernel, kernel_resource_updates);
    guest!(kernel, kernel_restore);
    guest!(kernel, kernel_scheduling);
    guest!(kernel, kernel_start);
}

mod ldap {
    guest!(ldap, ldap_bind_extensions);
    guest!(ldap, ldap_nt_registry);
    guest!(ldap, ldap_updates);
    #[cfg(feature = "wine-extensions")]
    guest!(ldap, ldap_wine_extensions);
}

mod lead {
    guest!(lead, lead_user_pfn);
}

mod light {
    guest!(light, light_context);
    guest!(light, light_core);
    guest!(light, light_legacy);
    guest!(light, light_popup);
    guest!(light, light_property);
    guest!(light, light_scale);
    guest!(light, light_shell);
    guest!(light, light_stream);
    guest!(light, light_zone);
}

mod media {
    guest!(media, media_avi_clipboard);
    guest!(media, media_avrt);
    guest!(media, media_mf_attributes);
    guest!(media, media_mf_descriptor);
    guest!(media, media_mf_devices);
    guest!(media, media_mf_format);
    guest!(media, media_opencl);
    guest!(media, media_winedmo);
    guest!(media, media_winegstreamer);
}

mod network {
    guest!(network, network_groups);
    guest!(network, network_icmp);
    guest!(network, network_ipconfig);
    guest!(network, network_legacy_echo);
    guest!(network, network_local_services);
    guest!(network, network_mpr);
    guest!(network, network_netserver);
    guest!(network, network_netuse);
    guest!(network, network_wep);
    guest!(network, network_wlan);
}

mod nt {
    guest!(nt, nt_user_thread);
    guest!(nt, nt_extra_local);
    guest!(nt, nt_user_process);
    guest!(nt, nt_io_pipe);
    guest!(nt, nt_io_cancel);
    guest!(nt, nt_io_files);
    guest!(nt, nt_actctx);
    guest!(nt, nt_chkstk);
    guest!(nt, nt_completion);
    guest!(nt, nt_data_and_text);
    guest!(nt, nt_delay_import);
    guest!(nt, nt_directory);
    guest!(nt, nt_environment_swap);
    guest!(nt, nt_loader_events);
    guest!(nt, nt_local_lists);
    guest!(nt, nt_object_wait);
}

mod pe {
    guest!(pe, pe_alpc_ports);
    guest!(pe, pe_data_lifetime);
    guest!(pe, pe_lpc_concurrent);
    guest!(pe, pe_lpc_ports);
    guest!(pe, pe_thunk_protection);
}

mod rpc {
    guest!(rpc, rpc_call_attributes);
    guest!(rpc, rpc_contexts);
    guest!(rpc, rpc_error_blob);
    guest!(rpc, rpc_hard_struct);
    guest!(rpc, rpc_identity);
    guest!(rpc, rpc_interpreter);
    guest!(rpc, rpc_legacy);
    guest!(rpc, rpc_listener);
    guest!(rpc, rpc_mapper);
    guest!(rpc, rpc_mes_oi2);
    guest!(rpc, rpc_mutex);
    guest!(rpc, rpc_names);
    guest!(rpc, rpc_principal);
    guest!(rpc, rpc_tables);
    guest!(rpc, rpc_transport);
}

mod services {
    guest!(services, services_wevt_more);
    guest!(services, services_backup);
    guest!(services, services_options);
    guest!(services, services_ordinals);
    guest!(services, services_pdh);
    guest!(services, services_policy);
    guest!(services, services_profile);
    guest!(services, services_scm);
    guest!(services, services_security);
    guest!(services, services_token);
    guest!(services, services_wmi);
}

mod setup {
    guest!(setup, setup_file_copy);
    guest!(setup, setup_install);
    guest!(setup, setup_local_nodes);
    guest!(setup, setup_ranges);
    guest!(setup, setup_resources);
    guest!(setup, setup_sdb);
    guest!(setup, setup_software);
    guest!(setup, setup_support);
}

mod shell {
    guest!(shell, shell_propsys_more);
    guest!(shell, shell_appbar_tray);
    guest!(shell, shell_association_library);
    guest!(shell, shell_browse_ordinals);
    guest!(shell, shell_environment_block);
    guest!(shell, shell_file_open);
    guest!(shell, shell_icon_legacy);
    guest!(shell, shell_link_selection);
    guest!(shell, shell_storage);
    guest!(shell, shell_window_services);
}

mod theme {
    guest!(theme, theme_colorization);
    guest!(theme, theme_composition);
    guest!(theme, theme_compositor);
    guest!(theme, theme_immersive);
    guest!(theme, theme_ini);
    guest!(theme, theme_nls);
    guest!(theme, theme_services);
    guest!(theme, theme_shared);
    guest!(theme, theme_stream);
    guest!(theme, theme_thumbnails);
}

mod trust {
    guest!(trust, trust_catalog);
    guest!(trust, trust_cdf);
    guest!(trust, trust_issuer);
    guest!(trust, trust_ldap);
    guest!(trust, trust_registration);
    guest!(trust, trust_sip);
    guest!(trust, trust_softpub);
    guest!(trust, trust_state);
}

mod user {
    guest!(user, user_desktop_job);
    guest!(user, user_dialog_switch);
    guest!(user, user_fixed_input);
    guest!(user, user_hook_scroll);
    guest!(user, user_hooks);
    guest!(user, user_ime);
    guest!(user, user_messages);
    guest!(user, user_touch_power);
    guest!(user, user_wow);
}

mod vulkan {
    guest!(vulkan, vulkan_dispatch);
    guest!(vulkan, vulkan_nt_token_access);
    guest!(vulkan, vulkan_nt_token_audit);
    guest!(vulkan, vulkan_transfer);
}

mod win32u {
    guest!(win32u, win32u_verified);
    guest!(win32u, win32u_client);
    guest!(win32u, win32u_device);
    guest!(win32u, win32u_display, "gdi32");
    guest!(win32u, win32u_fences);
    guest!(win32u, win32u_heaps);
    guest!(win32u, win32u_icons);
    guest!(win32u, win32u_interactive);
}

mod wined3d {
    guest!(wined3d, wined3d_compute);
    guest!(wined3d, wined3d_objects);
    guest!(wined3d, wined3d_pipeline);
    guest!(wined3d, wined3d_resources);
    guest!(wined3d, wined3d_stateblock);
    guest!(wined3d, wined3d_surfaces);
    guest!(wined3d, wined3d_swapchain);
}
