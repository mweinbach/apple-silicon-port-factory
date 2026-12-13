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
