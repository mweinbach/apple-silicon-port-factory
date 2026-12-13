//! Win64 ABI and behavior checks for the Wine 12 binding work.
//!
//! Each source builds with the same guest SDK and check.h as the core
//! Windows corpus. Tests use private drives and verify guest assertions,
//! normal exit, prewarming and cache hits. No Wine installation is required.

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

mod advapi {
    guest!(advapi, advapi_com_forwards);
    guest!(advapi, advapi_access);
    guest!(advapi, advapi_acl);
    guest!(advapi, advapi_callback_rejection);
    guest!(advapi, advapi_compat_status);
    guest!(advapi, advapi_descriptor);
    guest!(advapi, advapi_etw);
    guest!(advapi, advapi_eventlog);
    guest!(advapi, advapi_local_queries);
    guest!(advapi, advapi_localdata);
    guest!(advapi, advapi_lookup_mixed);
    guest!(advapi, advapi_native_log, "advapi32");
    guest!(advapi, advapi_policy);
    guest!(advapi, advapi_private_object);
    guest!(advapi, advapi_registry);
    guest!(advapi, advapi_status_apc);
    guest!(advapi, advapi_trustee);
    guest!(advapi, advapi_wpp);
    guest!(advapi, etw_classic);
    guest!(advapi, win32_perflib);
}

mod automation {
    guest!(automation, array_legacy);
    guest!(automation, atl_fields);
    guest!(automation, atl_persist);
    guest!(automation, atl_type);
    guest!(automation, clr_hash);
    guest!(automation, clr_token);
    guest!(automation, com_wire);
    guest!(automation, ftm_global);
    guest!(automation, ftm_wire);
    guest!(automation, mapi_idle, "user32");
    guest!(automation, mapi_local);
    guest!(automation, mapi_storage, "ole32");
    guest!(automation, mapi_threads, "user32");
    guest!(automation, mapi_wrap);
    guest!(automation, mscoree);
    guest!(automation, ole_activation);
    guest!(automation, ole_advisory);
    guest!(automation, ole_array_iid);
    guest!(automation, ole_async, "ole32");
    guest!(automation, ole_bstr_cache);
    guest!(automation, ole_builtin);
    guest!(automation, ole_cache);
    guest!(automation, ole_call_context, "ole32");
    guest!(automation, ole_callbacks);
    guest!(automation, ole_clr_library);
    guest!(automation, ole_compound);
    guest!(automation, ole_comwait, "user32");
    guest!(automation, ole_context);
    guest!(automation, ole_createex);
    guest!(automation, ole_dragdrop);
    guest!(automation, ole_fill);
    guest!(automation, ole_foreground, "ole32");
    guest!(automation, ole_frame);
    guest!(automation, ole_handler);
    guest!(automation, ole_icons);
    guest!(automation, ole_interfaces);
    guest!(automation, ole_libraries);
    guest!(automation, ole_lifecycle);
    guest!(automation, ole_link_ex, "ole32");
    guest!(automation, ole_links, "ole32");
    guest!(automation, ole_locale);
    guest!(automation, ole_moniker_wire);
    guest!(automation, ole_objref);
    guest!(automation, ole_owners);
    guest!(automation, ole_presentation);
    guest!(automation, ole_property);
    guest!(automation, ole_relative, "ole32");
    guest!(automation, ole_retire);
    guest!(automation, ole_rot);
    guest!(automation, ole_spy);
    guest!(automation, ole_static, "ole32");
    guest!(automation, ole_storage_menu);
    guest!(automation, ole_stream);
    guest!(automation, ole_typelib);
    guest!(automation, ole_wire);
    guest!(automation, ole_wmf_wire);
    guest!(automation, oleaut_dispatch);
    guest!(automation, oleaut_format);
    guest!(automation, oleaut_numparse);
    guest!(automation, oleaut_operators);
    guest!(automation, ro_param_iid);
    guest!(automation, typelib_active, "ole32");
    guest!(automation, typelib_create);
    guest!(automation, typelib_edit);
    guest!(automation, typelib_forward);
    guest!(automation, typelib_interface, "ole32");
    guest!(automation, typelib_module);
    guest!(automation, typelib_optional);
    guest!(automation, typelib_sltg);
}

mod crypto {
    guest!(crypto, cabinet_version);
    guest!(crypto, cng_contexts);
    guest!(crypto, cng_discovery);
    guest!(crypto, cng_interfaces);
    guest!(crypto, cng_notify);
    guest!(crypto, crypt32);
    guest!(crypto, crypt32_codecs);
    guest!(crypto, crypt32_defaults);
    guest!(crypto, crypt32_headers);
    guest!(crypto, crypt32_links);
    guest!(crypto, crypt32_msg);
    guest!(crypto, crypt32_physical);
    guest!(crypto, crypt32_points);
    guest!(crypto, crypt32_provider);
    guest!(crypto, crypt32_queryfile);
    guest!(crypto, crypt32_rdn);
    guest!(crypto, crypt32_update);
    guest!(crypto, secur32_local);
    guest!(crypto, sfc_local);
    guest!(crypto, softpub_split);
    guest!(crypto, winsqlite3_prepare);
    guest!(crypto, winsqlite3_values);
    guest!(crypto, winsqlite3_vtab);
    guest!(crypto, wintrust_admin);
    guest!(crypto, wintrust_asn1);
    guest!(crypto, wintrust_indirect);
    guest!(crypto, wintrust_metadata);
    guest!(crypto, wintrust_usages);
}

mod d3dx {
    guest!(d3dx, d3dcompiler_legacy);
    guest!(d3dx, d3dx10_mesh);
    guest!(d3dx, d3dx10_mesh_opt);
    guest!(d3dx, d3dx10_skin);
    guest!(d3dx, d3dx10_skin_compact);
    guest!(d3dx, d3dx9_atlas_pack);
    guest!(d3dx, d3dx9_cache_order);
    guest!(d3dx, d3dx9_controller);
    guest!(d3dx, d3dx9_fill);
    guest!(d3dx, d3dx9_frames);
    guest!(d3dx, d3dx9_gutter);
    guest!(d3dx, d3dx9_hierarchy);
    guest!(d3dx, d3dx9_imt);
    guest!(d3dx, d3dx9_keyframes);
    guest!(d3dx, d3dx9_mesh);
    guest!(d3dx, d3dx9_mesh_object);
    guest!(d3dx, d3dx9_mesh_parts);
    guest!(d3dx, d3dx9_mesh_strip);
    guest!(d3dx, d3dx9_mesh_weld);
    guest!(d3dx, d3dx9_normal_map);
    guest!(d3dx, d3dx9_patch_object);
    guest!(d3dx, d3dx9_primitives);
    guest!(d3dx, d3dx9_prt);
    guest!(d3dx, d3dx9_requirements);
    guest!(d3dx, d3dx9_sh);
    guest!(d3dx, d3dx9_sh_project);
    guest!(d3dx, d3dx9_simplify);
    guest!(d3dx, d3dx9_skin);
    guest!(d3dx, d3dx9_surface_load);
    guest!(d3dx, d3dx9_surface_save);
    guest!(d3dx, d3dx9_tangent);
    guest!(d3dx, d3dx9_tessellate);
    guest!(d3dx, d3dx9_texture_load);
    guest!(d3dx, d3dx9_valid_patch);
    guest!(d3dx, d3dx9_volume);
    guest!(d3dx, d3dx9_volume_save);
    guest!(d3dx, d3dx9_xanimation);
    guest!(d3dx, d3dx9_xeffects);
    guest!(d3dx, d3dx9_xmesh);
    guest!(d3dx, d3dx9_xpatch);
    guest!(d3dx, d3dx_dxgi_filter);
    guest!(d3dx, d3dx_dxgi_math);
    guest!(d3dx, d3dx_texture_com);
    guest!(d3dx, d3dx_texture_save);
    guest!(d3dx, d3dx_versions);
    guest!(d3dx, d3dx_xfile);
    guest!(d3dx, image_index);
}

mod dbghelp {
    guest!(dbghelp, dbg_module);
    guest!(dbghelp, dbg_paths);
    guest!(dbghelp, dbg_scope);
    guest!(dbghelp, dbg_source_tokens);
    guest!(dbghelp, dbghelp_entry);
    guest!(dbghelp, dbghelp_home);
    guest!(dbghelp, dbghelp_inline);
    guest!(dbghelp, dbghelp_source_lines);
    guest!(dbghelp, dbghelp_supplement);
    guest!(dbghelp, dbghelp_symbols);
    guest!(dbghelp, dbghelp_type_info);
    guest!(dbghelp, dbghelp_undname);
}

mod desktop {
    guest!(desktop, dispatch_notification, "user32");
    guest!(desktop, gdi_batch, "user32", "gdi32");
    guest!(desktop, gdi_color, "gdi32", "user32");
    guest!(desktop, gdi_dib);
    guest!(desktop, gdi_font_extensions);
    guest!(desktop, gdi_font_resources);
    guest!(desktop, gdi_marks, "user32", "gdi32");
    guest!(desktop, gdi_memory);
    guest!(desktop, gdi_opentype);
    guest!(desktop, gdi_pen, "gdi32");
    guest!(desktop, gdi_script, "gdi32");
    guest!(desktop, gdi_wmf);
    guest!(desktop, mscms_postscript);
    guest!(desktop, user32_contacts);
    guest!(desktop, user32_controls);
    guest!(desktop, user32_conversation);
    guest!(desktop, user32_copy);
    guest!(desktop, user32_copy_mono, "user32", "gdi32");
    guest!(desktop, user32_dc);
    guest!(desktop, user32_dde);
    guest!(desktop, user32_delivery);
    guest!(desktop, user32_dialog_failure, "user32");
    guest!(desktop, user32_directory, "user32");
    guest!(desktop, user32_edit_layout, "user32", "gdi32");
    guest!(desktop, user32_gui_resources, "user32", "gdi32");
    guest!(desktop, user32_labels, "user32", "gdi32");
    guest!(desktop, user32_layers);
    guest!(desktop, user32_list_input, "user32", "gdi32");
    guest!(desktop, user32_mdi);
    guest!(desktop, user32_menu_oem, "user32");
    guest!(desktop, user32_owner_draw);
    guest!(desktop, user32_paint);
    guest!(desktop, user32_stock_cursor);
    guest!(desktop, user32_window_frame);
    guest!(desktop, user32_window_owner, "user32");
    guest!(desktop, user32_window_shell);
    guest!(desktop, uxtheme_style);
    guest!(desktop, win32u_clients, "user32");
    guest!(desktop, win32u_create);
    guest!(desktop, win32u_devices);
    guest!(desktop, win32u_dib);
    guest!(desktop, win32u_drag, "user32");
    guest!(desktop, win32u_keyed);
    guest!(desktop, win32u_kmt, "gdi32", "user32");
    guest!(desktop, win32u_monitor);
    guest!(desktop, win32u_mouse);
    guest!(desktop, win32u_pointer);
    guest!(desktop, win32u_selectors, "user32", "gdi32");
    guest!(desktop, win32u_state);
    guest!(desktop, win32u_station);
    guest!(desktop, win32u_surface);
    guest!(desktop, window_ops);
}

mod forwards {
    guest!(forwards, d3d11_kmt);
    guest!(forwards, directplay_factories);
}

mod gdiplus {
    guest!(gdiplus, gdiplus_abort);
    guest!(gdiplus, gdiplus_codecs);
    guest!(gdiplus, gdiplus_core);
    guest!(gdiplus, gdiplus_directdraw);
    guest!(gdiplus, gdiplus_effects);
    guest!(gdiplus, gdiplus_enumerate);
    guest!(gdiplus, gdiplus_extended_effects);
    guest!(gdiplus, gdiplus_fonts);
    guest!(gdiplus, gdiplus_formats, "user32", "gdi32");
    guest!(gdiplus, gdiplus_fourcc);
    guest!(gdiplus, gdiplus_indexed);
    guest!(gdiplus, gdiplus_indexed_metadata);
    guest!(gdiplus, gdiplus_line_warp);
    guest!(gdiplus, gdiplus_metafile_active);
    guest!(gdiplus, gdiplus_metafile_conversion);
    guest!(gdiplus, gdiplus_metafile_stream);
    guest!(gdiplus, gdiplus_metafile_wmf);
    guest!(gdiplus, gdiplus_metafile_wmfc);
    guest!(gdiplus, gdiplus_palette);
    guest!(gdiplus, gdiplus_path_gradient);
    guest!(gdiplus, gdiplus_playback);
    guest!(gdiplus, gdiplus_playback_data);
    guest!(gdiplus, gdiplus_playback_paths, "gdi32", "user32");
    guest!(gdiplus, gdiplus_playback_raster);
    guest!(gdiplus, gdiplus_properties);
    guest!(gdiplus, gdiplus_record);
    guest!(gdiplus, gdiplus_text);
    guest!(gdiplus, gdiplus_texture, "user32");
    guest!(gdiplus, gdiplus_tiff, "ole32");
    guest!(gdiplus, gdiplus_wide_png);
    guest!(gdiplus, gdiplus_wmf_bitblt);
}

mod icu {
    guest!(icu, icu_alias_sample);
    guest!(icu, icu_bidi);
    guest!(icu, icu_collation);
    guest!(icu, icu_collation_images);
    guest!(icu, icu_conversion);
    guest!(icu, icu_currency);
    guest!(icu, icu_dates);
    guest!(icu, icu_default_locale);
    guest!(icu, icu_locale_trace);
    guest!(icu, icu_messages);
    guest!(icu, icu_mlang);
    guest!(icu, icu_mlang_break);
    guest!(icu, icu_mlang_font, "gdi32", "user32");
    guest!(icu, icu_mlang_mime);
    guest!(icu, icu_mlang_options);
    guest!(icu, icu_mlang_stream);
    guest!(icu, icu_numbers);
    guest!(icu, icu_regex);
    guest!(icu, icu_trie);
}

mod installer {
    guest!(installer, input_scope);
    guest!(installer, msi_automation);
    guest!(installer, msi_collections, "advapi32");
    guest!(installer, msi_environment, "advapi32");
    guest!(installer, msi_feature);
    guest!(installer, msi_interchange);
    guest!(installer, msi_preview);
    guest!(installer, msi_records);
    guest!(installer, msi_registration, "advapi32");
    guest!(installer, msi_script);
    guest!(installer, msi_sequence, "msi");
    guest!(installer, msi_streams);
    guest!(installer, msi_transform);
    guest!(installer, msi_ui);
    guest!(installer, msi_view);
    guest!(installer, power_tsf);
}

mod kernel32 {
    guest!(kernel32, kernel32_console);
    guest!(kernel32, kernel32_console_state);
    guest!(kernel32, kernel_backup);
    guest!(kernel32, kernel_clock_validation);
    guest!(kernel32, kernel_copy_progress);
    guest!(kernel32, kernel_file);
    guest!(kernel32, kernel_file_io);
    guest!(kernel32, kernel_file_locks);
    guest!(kernel32, kernel_grants);
    guest!(kernel32, kernel_heap);
    guest!(kernel32, kernel_loader);
    guest!(kernel32, kernel_memory_pressure);
    guest!(kernel32, kernel_mui);
    guest!(kernel32, kernel_nls);
    guest!(kernel32, kernel_policy);
    guest!(kernel32, kernel_pool);
    guest!(kernel32, kernel_psapi);
    guest!(kernel32, kernel_pss);
    guest!(kernel32, kernel_systime);
    guest!(kernel32, kernel_version);
    guest!(kernel32, memory_context);
    guest!(kernel32, process_model);
}

mod media {
    guest!(media, avi_wave);
    guest!(media, avicodec);
    guest!(media, avifil32);
    guest!(media, avihandler);
    guest!(media, avipersist);
    guest!(media, mf);
    guest!(media, mf_aggregate);
    guest!(media, mf_alloc_transcode);
    guest!(media, mf_asf);
    guest!(media, mf_asf_activation);
    guest!(media, mf_asf_index);
    guest!(media, mf_asf_packets);
    guest!(media, mf_clock);
    guest!(media, mf_d3d12_sync);
    guest!(media, mf_dx9_surface);
    guest!(media, mf_dxgi_allocator);
    guest!(media, mf_dxgi_reentrant);
    guest!(media, mf_movie_guest);
    guest!(media, mf_playlist);
    guest!(media, mf_streams);
    guest!(media, mf_transcode_topology);
    guest!(media, mf_video_formats);
    guest!(media, mf_wave_archive);
    guest!(media, mf_wm_encoder);
    guest!(media, mf_writers);
    guest!(media, mfplat_callbacks);
    guest!(media, mfplat_plugin);
    guest!(media, mfplat_queues);
    guest!(media, mfplat_reply);
    guest!(media, mfplat_scheduling);
    guest!(media, winmm_mci);
    guest!(media, winmm_mci_limits, "user32", "advapi32");
    guest!(media, winmm_wave);
    guest!(media, xaudio_slots);
}

mod msvcp {
    guest!(msvcp, codecvt_legacy);
    guest!(msvcp, concrt140_containers);
    guest!(msvcp, concrt140_resources);
    guest!(msvcp, concrt140_trace);
    guest!(msvcp, concrt_context);
    guest!(msvcp, msvcm_codepage);
    guest!(msvcp, msvcp_chore);
    guest!(msvcp, msvcp_codecvt);
    guest!(msvcp, msvcp_copyfmt);
    guest!(msvcp, msvcp_ctraits);
    guest!(msvcp, msvcp_desktop);
    guest!(msvcp, msvcp_facet_edges);
    guest!(msvcp, msvcp_facet_lifetime);
    guest!(msvcp, msvcp_facets);
    guest!(msvcp, msvcp_fields);
    guest!(msvcp, msvcp_filebuf);
    guest!(msvcp, msvcp_filebuf_cp932);
    guest!(msvcp, msvcp_filesystem);
    guest!(msvcp, msvcp_floatbits);
    guest!(msvcp, msvcp_init_flush);
    guest!(msvcp, msvcp_ios);
    guest!(msvcp, msvcp_ios_copy);
    guest!(msvcp, msvcp_ios_facet);
    guest!(msvcp, msvcp_istream);
    guest!(msvcp, msvcp_legacy_streams);
    guest!(msvcp, msvcp_legacy_strings);
    guest!(msvcp, msvcp_legacy_threading);
    guest!(msvcp, msvcp_locale_isolation);
    guest!(msvcp, msvcp_locale_purecall);
    guest!(msvcp, msvcp_locale_timefmt);
    guest!(msvcp, msvcp_locale_values);
    guest!(msvcp, msvcp_messages);
    guest!(msvcp, msvcp_money);
    guest!(msvcp, msvcp_num_lifetime);
    guest!(msvcp, msvcp_ostream);
    guest!(msvcp, msvcp_runtime);
    guest!(msvcp, msvcp_standard);
    guest!(msvcp, msvcp_standard_getters);
    guest!(msvcp, msvcp_streambuf);
    guest!(msvcp, msvcp_strtransfer);
    guest!(msvcp, msvcp_support);
    guest!(msvcp, msvcp_wide);

    // Each purecall handler terminates its own guest. Exercise the other
    // provider and slot pairs in separate processes using the same checks.
    macro_rules! facet_slot {
        ($test:ident, $provider:literal, $slot:literal) => {
            #[test]
            fn $test() {
                super::super::run_core_guest(
                    "msvcp_locale_purecall",
                    concat!(
                        "#define FACET_PROVIDER ", $provider, "\n",
                        "#define FACET_SLOT ", $slot, "\n",
                        include_str!("msvcp/msvcp_locale_purecall.c"),
                    ),
                    &[],
                );
            }
        };
    }

    facet_slot!(msvcp_locale_purecall_110_1, 110, 1);
    facet_slot!(msvcp_locale_purecall_110_2, 110, 2);
    facet_slot!(msvcp_locale_purecall_120_1, 120, 1);
    facet_slot!(msvcp_locale_purecall_120_2, 120, 2);
    facet_slot!(msvcp_locale_purecall_140_2, 140, 2);
    facet_slot!(msvcp_locale_purecall_141_1, 141, 1);
    facet_slot!(msvcp_locale_purecall_141_2, 141, 2);
}

mod msvcrt {
    guest!(msvcrt, crt_complex);
    guest!(msvcrt, crt_decimal);
    guest!(msvcrt, crt_legacy_math);
    guest!(msvcrt, crt_legacy_math_direct);
    guest!(msvcrt, crt_legacy_math_range);
    guest!(msvcrt, crt_mbcs);
    guest!(msvcrt, crt_vc120_remainder);
    guest!(msvcrt, legacy_async);
    guest!(msvcrt, legacy_beep);
    guest!(msvcrt, legacy_calendar);
    guest!(msvcrt, legacy_classes);
    guest!(msvcrt, legacy_collate);
    guest!(msvcrt, legacy_concrt);
    guest!(msvcrt, legacy_cscan);
    guest!(msvcrt, legacy_handlers);
    guest!(msvcrt, legacy_ieee);
    guest!(msvcrt, legacy_integer);
    guest!(msvcrt, legacy_ioinfo);
    guest!(msvcrt, legacy_lctime);
    guest!(msvcrt, legacy_lctime_vc);
    guest!(msvcrt, legacy_locale);
    guest!(msvcrt, legacy_mbcs_pmt);
    guest!(msvcrt, legacy_multibyte);
    guest!(msvcrt, legacy_numeric);
    guest!(msvcrt, legacy_paths);
    guest!(msvcrt, legacy_pre80);
    guest!(msvcrt, legacy_pre80_abi);
    guest!(msvcrt, legacy_pre80_scan);
    guest!(msvcrt, legacy_printf);
    guest!(msvcrt, legacy_runtime);
    guest!(msvcrt, legacy_scan);
    guest!(msvcrt, legacy_secure);
    guest!(msvcrt, legacy_startup);
    guest!(msvcrt, legacy_stdio);
    guest!(msvcrt, legacy_strftime);
    guest!(msvcrt, legacy_systime);
    guest!(msvcrt, legacy_task_group);
    guest!(msvcrt, legacy_tasks);
    guest!(msvcrt, legacy_tasks_old);
    guest!(msvcrt, legacy_timer);
    guest!(msvcrt, legacy_typeinfo);
    guest!(msvcrt, legacy_utility);
    guest!(msvcrt, legacy_validation);
    guest!(msvcrt, legacy_versions);
    guest!(msvcrt, legacy_wctype);
    guest!(msvcrt, vcruntime);
}

mod network {
    guest!(network, dhcp_madcap);
    guest!(network, inetcomm_body);
    guest!(network, inetcomm_headers);
    guest!(network, inetcomm_multipart);
    guest!(network, inetcomm_props);
    guest!(network, inetcomm_table);
    guest!(network, iphlpapi_identity);
    guest!(network, iphlpapi_notify);
    guest!(network, iphlpapi_offline);
    guest!(network, iphlpapi_tables);
    guest!(network, mpr);
    guest!(network, netapi32);
    guest!(network, netapi32_local);
    guest!(network, netapi32_names);
    guest!(network, netapi32_paths);
    guest!(network, netapi32_strings);
    guest!(network, urlmon);
    guest!(network, urlmon_actions);
    guest!(network, urlmon_factory);
    guest!(network, urlmon_history);
    guest!(network, urlmon_links);
    guest!(network, urlmon_media, "ole32");
    guest!(network, urlmon_mime);
    guest!(network, urlmon_protocol);
    guest!(network, urlmon_stream);
    guest!(network, urlmon_zones);
    guest!(network, winhttp_proxy);
    guest!(network, winhttp_url);
    guest!(network, wininet_aliases);
    guest!(network, wininet_cache);
    guest!(network, wininet_cache_files);
    guest!(network, wininet_cache_groups);
    guest!(network, wininet_cache_request);
    guest!(network, wininet_callbacks);
    guest!(network, wininet_cookie_sites);
    guest!(network, wininet_cookies);
    guest!(network, wininet_crack);
    guest!(network, wininet_gopher);
    guest!(network, wininet_offline);
    guest!(network, wininet_ordinals);
    guest!(network, wininet_quota);
    guest!(network, wininet_response);
    guest!(network, wininet_upload);
    guest!(network, ws2_address);
    guest!(network, ws2_change);
    guest!(network, ws2_controls);
    guest!(network, ws2_location);
    guest!(network, ws2_namespace);
    guest!(network, ws2_notify);
    guest!(network, ws2_offline);
    guest!(network, ws2_records);
    guest!(network, wsock32);
}

mod ntdll {
    guest!(ntdll, crt_format);
    guest!(ntdll, loader_info);
    guest!(ntdll, ntdll_atoms);
    guest!(ntdll, ntdll_balanced);
    guest!(ntdll, ntdll_counted_cp);
    guest!(ntdll, ntdll_cpu_area);
    guest!(ntdll, ntdll_crt_text);
    guest!(ntdll, ntdll_crt_util);
    guest!(ntdll, ntdll_cutover);
    guest!(ntdll, ntdll_debug_print);
    guest!(ntdll, ntdll_descriptor);
    guest!(ntdll, ntdll_digests);
    guest!(ntdll, ntdll_flush);
    guest!(ntdll, ntdll_format_message);
    guest!(ntdll, ntdll_frames);
    guest!(ntdll, ntdll_function_table);
    guest!(ntdll, ntdll_keyed);
    guest!(ntdll, ntdll_loader_path);
    guest!(ntdll, ntdll_mapped_file);
    guest!(ntdll, ntdll_module_snapshot);
    guest!(ntdll, ntdll_native);
    guest!(ntdll, ntdll_nls_context);
    guest!(ntdll, ntdll_numeric);
    guest!(ntdll, ntdll_parameters);
    guest!(ntdll, ntdll_prefix);
    guest!(ntdll, ntdll_private_sd);
    guest!(ntdll, ntdll_registry);
    guest!(ntdll, ntdll_registry_table, "advapi32");
    guest!(ntdll, ntdll_relocation);
    guest!(ntdll, ntdll_resource);
    guest!(ntdll, ntdll_resource_bytes);
    guest!(ntdll, ntdll_resource_convert);
    guest!(ntdll, ntdll_resource_enum);
    guest!(ntdll, ntdll_scatter);
    guest!(ntdll, ntdll_sections);
    guest!(ntdll, ntdll_short_name);
    guest!(ntdll, ntdll_sid_copy);
    guest!(ntdll, ntdll_sid_names);
    guest!(ntdll, ntdll_sync_objects);
    guest!(ntdll, ntdll_timer);
    guest!(ntdll, ntdll_tp);
    guest!(ntdll, ntdll_tp_io);
    guest!(ntdll, ntdll_tp_pages);
    guest!(ntdll, ntdll_user_security);
    guest!(ntdll, ntdll_virtual_unwind);
    guest!(ntdll, ntdll_volume);
    guest!(ntdll, resource_directory);
    guest!(ntdll, rtl_heap);
}

mod odbc {
    guest!(odbc, odbc_arrays);
    guest!(odbc, odbc_bookmarks);
    guest!(odbc, odbc_catalog);
    guest!(odbc, odbc_cursor);
    guest!(odbc, odbc_descriptors);
    guest!(odbc, odbc_wait);
}

mod rpc {
    guest!(rpc, rpc_arrays);
    guest!(rpc, rpc_bindings);
    guest!(rpc, rpc_bytecount);
    guest!(rpc, rpc_capabilities);
    guest!(rpc, rpc_com);
    guest!(rpc, rpc_context);
    guest!(rpc, rpc_convert);
    guest!(rpc, rpc_extended);
    guest!(rpc, rpc_managers);
    guest!(rpc, rpc_mes);
    guest!(rpc, rpc_ndr_cleanup);
    guest!(rpc, rpc_pickle);
    guest!(rpc, rpc_procedure);
    guest!(rpc, rpc_properties);
    guest!(rpc, rpc_records);
    guest!(rpc, rpc_registry, "advapi32");
    guest!(rpc, rpc_stub_memory);
    guest!(rpc, rpc_tower);
    guest!(rpc, rpc_usermarshal);
    guest!(rpc, rpc_usermarshal_ole);
    guest!(rpc, rpc_widl, "rpcrt4");
    guest!(rpc, rpc_xmit);
}

mod setupapi {
    guest!(setupapi, setup_devices);
    guest!(setupapi, setup_icons, "advapi32", "user32");
    guest!(setupapi, setup_profiles);
    guest!(setupapi, setup_queries);
    guest!(setupapi, setup_query_watch, "advapi32");
    guest!(setupapi, setup_tools);
}

mod shell {
    guest!(shell, comdlg32_file, "user32");
    guest!(shell, comdlg32_find);
    guest!(shell, comdlg32_print, "gdi32", "user32");
    guest!(shell, propsys);
    guest!(shell, propsys_canonical);
    guest!(shell, propsys_enum);
    guest!(shell, propsys_marshal);
    guest!(shell, propsys_schema);
    guest!(shell, propsys_storage);
    guest!(shell, propsys_version);
    guest!(shell, shell_accept, "advapi32");
    guest!(shell, shell_assoc, "advapi32");
    guest!(shell, shell_browse, "user32", "ole32");
    guest!(shell, shell_columns);
    guest!(shell, shell_com);
    guest!(shell, shell_copy);
    guest!(shell, shell_delay);
    guest!(shell, shell_drag, "user32");
    guest!(shell, shell_drag_draw, "user32", "gdi32");
    guest!(shell, shell_edit);
    guest!(shell, shell_factory);
    guest!(shell, shell_forwards, "advapi32");
    guest!(shell, shell_handlers, "advapi32");
    guest!(shell, shell_icon_class, "advapi32");
    guest!(shell, shell_icon_equal);
    guest!(shell, shell_icon_handler, "advapi32");
    guest!(shell, shell_icon_links, "advapi32");
    guest!(shell, shell_icon_overlay);
    guest!(shell, shell_icon_persist, "ole32");
    guest!(shell, shell_icon_planes, "advapi32", "user32", "gdi32");
    guest!(shell, shell_icon_tasks);
    guest!(shell, shell_icons);
    guest!(shell, shell_limit_edit);
    guest!(shell, shell_menu, "user32", "advapi32");
    guest!(shell, shell_notify);
    guest!(shell, shell_ordinals);
    guest!(shell, shell_property);
    guest!(shell, shell_propsheet, "ole32", "advapi32");
    guest!(shell, shell_text);
    guest!(shell, shell_types);
    guest!(shell, shell_view);
    guest!(shell, shell_view_bag);
    guest!(shell, shellpaths);
    guest!(shell, shellprofile);
    guest!(shell, shellsettings);
    guest!(shell, shelltrack, "advapi32");
    guest!(shell, shlwapi_about, "user32");
    guest!(shell, shlwapi_alloc);
    guest!(shell, shlwapi_cancel, "user32");
    guest!(shell, shlwapi_com);
    guest!(shell, shlwapi_commands, "user32");
    guest!(shell, shlwapi_complete, "user32");
    guest!(shell, shlwapi_msgbox);
    guest!(shell, shlwapi_mui);
    guest!(shell, shlwapi_palette);
    guest!(shell, shlwapi_pidl);
    guest!(shell, shlwapi_regbag, "advapi32");
    guest!(shell, shlwapi_resources, "user32");
    guest!(shell, shlwapi_shellkey, "advapi32");
    guest!(shell, shlwapi_strings);
    guest!(shell, shlwapi_work);
}

mod ucrt {
    guest!(ucrt, ucrt_calendar);
    guest!(ucrt, ucrt_callback_abi);
    guest!(ucrt, ucrt_child);
    guest!(ucrt, ucrt_conio);
    guest!(ucrt, ucrt_conio_virtual);
    guest!(ucrt, ucrt_cpp_names);
    guest!(ucrt, ucrt_cvt);
    guest!(ucrt, ucrt_cxx);
    guest!(ucrt, ucrt_descriptor);
    guest!(ucrt, ucrt_directory);
    guest!(ucrt, ucrt_divide);
    guest!(ucrt, ucrt_except1);
    guest!(ucrt, ucrt_fh4);
    guest!(ucrt, ucrt_fileops);
    guest!(ucrt, ucrt_float);
    guest!(ucrt, ucrt_fpieee);
    guest!(ucrt, ucrt_heap);
    guest!(ucrt, ucrt_locale);
    guest!(ucrt, ucrt_locale_layout);
    guest!(ucrt, ucrt_m120_fenv);
    guest!(ucrt, ucrt_math_range);
    guest!(ucrt, ucrt_matherr);
    guest!(ucrt, ucrt_os_math);
    guest!(ucrt, ucrt_paths);
    guest!(ucrt, ucrt_process);
    guest!(ucrt, ucrt_round);
    guest!(ucrt, ucrt_setclock);
    guest!(ucrt, ucrt_signal_env);
    guest!(ucrt, ucrt_stat);
    guest!(ucrt, ucrt_stdio);
    guest!(ucrt, ucrt_strftime);
    guest!(ucrt, ucrt_temp);
    guest!(ucrt, ucrt_thread_exit);
    guest!(ucrt, ucrt_tz);
    guest!(ucrt, ucrt_uchar);
    guest!(ucrt, ucrt_utility);
    guest!(ucrt, ucrt_wctype);

    macro_rules! fh4 {
        ($test:ident, $feature:literal) => {
            #[test]
            fn $test() {
                super::super::run_core_guest(
                    "ucrt_fh4",
                    concat!("#define ", $feature, " 1\n", include_str!("ucrt/ucrt_fh4.c")),
                    &[],
                );
            }
        };
    }

    fh4!(ucrt_fh4_double, "WITH_DOUBLE");
    fh4!(ucrt_fh4_ios, "WITH_IOS");
    fh4!(ucrt_fh4_rtti, "WITH_RTTI");
}

mod vcruntime {
    guest!(vcruntime, vcrt_capture_110);
    guest!(vcruntime, vcrt_catch);
    guest!(vcruntime, vcrt_ehs);
    guest!(vcruntime, vcrt_filter);
    guest!(vcruntime, vcrt_local_unwind);
    guest!(vcruntime, vcrt_ppl_stack);
    guest!(vcruntime, vcrt_unexpected);
}

mod wldap32 {
    guest!(wldap32, ldap_controls);
    guest!(wldap32, ldap_pages);
    guest!(wldap32, ldap_search);
    guest!(wldap32, ldap_startup);
    guest!(wldap32, wldap_local);
    guest!(wldap32, wldap_options);
}
