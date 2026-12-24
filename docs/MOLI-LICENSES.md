# Licences inside Moli 1.1.35

Moli itself is MIT or Apache-2.0, at our choice. Its program file also holds other packages. This list is every outside
package in the lock file of tag v1.1.35 (1056 of them, all systems together, so the Linux file holds fewer), with the
licence that crates.io states. Collected 24 Dec 2026. It is a list and not legal advice.

Nexus does not ship Moli today: `scripts/get-moli.sh` fetches it from its makers. Whoever ships the two together must:

- pass on the licence texts and copyright lines of all packages. Moli's own archive holds only four notices besides its own
  two licence texts, and none for V8 or Stylo, so the full file still has to be made;
- for the 21 MPL-2.0 packages, say where their exact source is, and publish any change to those files. Nexus's own code stays as it is.

V8 itself is BSD-3-Clause, and carries further notices of its own.

## MPL-2.0

- app_units 0.7.8: crates.io
- cssparser 0.38.0: crates.io
- cssparser-macros 0.7.0: crates.io
- dtoa-short 0.3.5: crates.io
- dwrote 0.11.5: crates.io
- option-ext 0.2.0: crates.io
- selectors 0.41.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_atoms 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_derive 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_dom 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_static_prefs 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_traits 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- symphonia 0.6.1: crates.io
- symphonia-codec-aac 0.6.1: crates.io
- symphonia-common 0.6.1: crates.io
- symphonia-core 0.6.1: crates.io
- symphonia-metadata 0.6.1: crates.io
- to_shmem 0.6.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- to_shmem_derive 0.2.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- uluru 3.1.0: crates.io

## Taken from the makers' own copies, not from crates.io

- anyrender 0.16.0: <https://github.com/lexmount/anyrender?rev=633f2bdeca018ad672ca0c5c5dc4ff18e0fa13fd#633f2bdeca018ad672ca0c5c5dc4ff18e0fa13fd>
- anyrender_vello_cpu 0.20.0: <https://github.com/lexmount/anyrender?rev=633f2bdeca018ad672ca0c5c5dc4ff18e0fa13fd#633f2bdeca018ad672ca0c5c5dc4ff18e0fa13fd>
- cookie 0.18.1: <https://github.com/ldm0/cookie-rs?branch=priority#434e80cfcf2e99f92b1e7c8988a7add714c6ea96>
- curl 0.4.51: <https://github.com/lexmount/curl-rust?rev=9001bf8ca19e78e7169af36d15a67d6321b40c57#9001bf8ca19e78e7169af36d15a67d6321b40c57>
- curl-sys 0.4.91+curl-8.23.0: <https://github.com/lexmount/curl-rust?rev=9001bf8ca19e78e7169af36d15a67d6321b40c57#9001bf8ca19e78e7169af36d15a67d6321b40c57>
- fontique 0.11.0: <https://github.com/lexmount/parley?rev=4d65ba4b8de4c7bb815b683d3dd66e78ddd46731#4d65ba4b8de4c7bb815b683d3dd66e78ddd46731>
- form_urlencoded 1.2.2: <https://github.com/lexmount/rust-url?rev=ca9fcad2b99f20c30c28a618ad78410f6fd31161#ca9fcad2b99f20c30c28a618ad78410f6fd31161>
- glifo 0.6.0: <https://github.com/lexmount/vello?rev=34e7dcdbf7fc0c219c46c242b42f3447fdef2036#34e7dcdbf7fc0c219c46c242b42f3447fdef2036>
- gpui-ce 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_apple 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_collections 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_derive_refineable 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_linux 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_macos 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_macros 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_media 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_parley 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_platform 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_refineable 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_render 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_scheduler 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_shared_string 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_sum_tree 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_util 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_web 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_wgpu 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- gpui_ce_windows 0.4.0: <https://github.com/lexmount/gpui-ce?rev=790b1ae36a798e722a3ecb9040e5725f2adbcef0#790b1ae36a798e722a3ecb9040e5725f2adbcef0>
- idna 1.1.0: <https://github.com/lexmount/rust-url?rev=ca9fcad2b99f20c30c28a618ad78410f6fd31161#ca9fcad2b99f20c30c28a618ad78410f6fd31161>
- image_filters_types 0.1.0: <https://github.com/lexmount/anyrender?rev=633f2bdeca018ad672ca0c5c5dc4ff18e0fa13fd#633f2bdeca018ad672ca0c5c5dc4ff18e0fa13fd>
- krilla 0.8.2: <https://github.com/lexmount/krilla?rev=c1f42beeb7fcefd958c27e3a72c5f120eba071b7#c1f42beeb7fcefd958c27e3a72c5f120eba071b7>
- libjpeg-turbo-rs 0.9.0: <https://github.com/lexmount/libjpeg-turbo-rs?rev=82a1375407abda75ffc31ee0dad5920bc219d84e#82a1375407abda75ffc31ee0dad5920bc219d84e>
- openssl-sys 0.9.117: <https://github.com/lexmount/rust-openssl?rev=4497b245b09660f838dd00750616929b4cfe52ba#4497b245b09660f838dd00750616929b4cfe52ba>
- parlance 0.1.0: <https://github.com/lexmount/parley?rev=4d65ba4b8de4c7bb815b683d3dd66e78ddd46731#4d65ba4b8de4c7bb815b683d3dd66e78ddd46731>
- parley 0.11.0: <https://github.com/lexmount/parley?rev=4d65ba4b8de4c7bb815b683d3dd66e78ddd46731#4d65ba4b8de4c7bb815b683d3dd66e78ddd46731>
- parley_data 0.11.0: <https://github.com/lexmount/parley?rev=4d65ba4b8de4c7bb815b683d3dd66e78ddd46731#4d65ba4b8de4c7bb815b683d3dd66e78ddd46731>
- parley_emoji 0.11.0: <https://github.com/lexmount/parley?rev=4d65ba4b8de4c7bb815b683d3dd66e78ddd46731#4d65ba4b8de4c7bb815b683d3dd66e78ddd46731>
- parley_engine 0.11.0: <https://github.com/lexmount/parley?rev=4d65ba4b8de4c7bb815b683d3dd66e78ddd46731#4d65ba4b8de4c7bb815b683d3dd66e78ddd46731>
- pdf-writer 0.15.0: <https://github.com/typst/pdf-writer?rev=fdf090125f1e7209fa630c4ca1f5f29910c87c93#fdf090125f1e7209fa630c4ca1f5f29910c87c93>
- percent-encoding 2.3.2: <https://github.com/lexmount/rust-url?rev=ca9fcad2b99f20c30c28a618ad78410f6fd31161#ca9fcad2b99f20c30c28a618ad78410f6fd31161>
- rsmpeg 0.18.0+ffmpeg.8.0: <https://github.com/lexmount/rsmpeg?rev=a9fb542d8e2f0ca45e5d53ebe7a5033bb6487d2e#a9fb542d8e2f0ca45e5d53ebe7a5033bb6487d2e>
- rusty_ffmpeg 0.17.0+ffmpeg.8.1: <https://github.com/lexmount/rusty_ffmpeg?rev=375ec5897617ed8083afca9d57f634b62cda73fe#375ec5897617ed8083afca9d57f634b62cda73fe>
- selectors 0.41.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- servo_arc 0.5.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_atoms 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_derive 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_dom 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_malloc_size_of 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_static_prefs 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- stylo_taffy 0.3.0-beta.4: <https://github.com/DioxusLabs/blitz?rev=fb8d6c15e9ce062b3b41e71cd48988f0093506cc#fb8d6c15e9ce062b3b41e71cd48988f0093506cc>
- stylo_traits 0.22.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- subsetter 0.2.6: <https://github.com/lexmount/subsetter?rev=8d3815245835af309559c3b4a872d6a0a54913a9#8d3815245835af309559c3b4a872d6a0a54913a9>
- svgtypes 0.16.1: <https://github.com/lexmount/svgtypes?rev=520374d714d69f8e2dc93c81a9d6be559ecde3ff#520374d714d69f8e2dc93c81a9d6be559ecde3ff>
- taffy 0.15.0: <https://github.com/lexmount/taffy?rev=a211088bdcc1558843a5f22f5138382eedff6e1b#a211088bdcc1558843a5f22f5138382eedff6e1b>
- to_shmem 0.6.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- to_shmem_derive 0.2.0: <https://github.com/lexmount/stylo?rev=b31423f16ee6d8e8ec9f43a9bcb081a37f219c37#b31423f16ee6d8e8ec9f43a9bcb081a37f219c37>
- url 2.5.8: <https://github.com/lexmount/rust-url?rev=ca9fcad2b99f20c30c28a618ad78410f6fd31161#ca9fcad2b99f20c30c28a618ad78410f6fd31161>
- urlpattern 0.6.0: <https://github.com/lexmount/rust-urlpattern?rev=0cb2793ad3e6bc809fb3a2ff16075d6393dca056#0cb2793ad3e6bc809fb3a2ff16075d6393dca056>
- v8 158.1.0: <https://github.com/lexmount/moli_v8?rev=ccb36a867f5e67965b760a6d8cd8eea90a18ab37#ccb36a867f5e67965b760a6d8cd8eea90a18ab37>
- v_escape-base 0.1.0: <https://github.com/lexmount/v_escape?rev=d30e780f4d498ffae80e836bc046501f6dfde47a#d30e780f4d498ffae80e836bc046501f6dfde47a>
- v_htmlescape 0.17.0: <https://github.com/lexmount/v_escape?rev=d30e780f4d498ffae80e836bc046501f6dfde47a#d30e780f4d498ffae80e836bc046501f6dfde47a>
- v_xmlescape 0.1.0: <https://github.com/lexmount/v_escape?rev=d30e780f4d498ffae80e836bc046501f6dfde47a#d30e780f4d498ffae80e836bc046501f6dfde47a>
- vello_common 0.5.0: <https://github.com/lexmount/vello?rev=34e7dcdbf7fc0c219c46c242b42f3447fdef2036#34e7dcdbf7fc0c219c46c242b42f3447fdef2036>
- vello_cpu 0.5.0: <https://github.com/lexmount/vello?rev=34e7dcdbf7fc0c219c46c242b42f3447fdef2036#34e7dcdbf7fc0c219c46c242b42f3447fdef2036>
- wasm_dep_analyzer 0.4.0: <https://github.com/ldm0/wasm_dep_analyzer?branch=moli0#17df042b381db26705b13353a3daf52cbbd56ab1>
- xml5ever 0.40.1: <https://github.com/lexmount/html5ever?rev=4574311c63e79bba7d4ddb98cb0562d8dad499ee#4574311c63e79bba7d4ddb98cb0562d8dad499ee>

## All, by licence

**MIT OR Apache-2.0** (450): accesskit 0.24.1, accesskit_atspi_common 0.19.1, accesskit_consumer 0.37.0, accesskit_consumer 0.38.0, accesskit_macos 0.26.3, accesskit_unix 0.22.1, accesskit_windows 0.33.1, aes 0.9.2, ahash 0.8.12, aligned 0.4.3, allocator-api2 0.2.21, android_system_properties 0.1.6, anstream 1.0.0, anstyle 1.0.14, anstyle-parse 1.0.0, anstyle-query 1.1.5, anstyle-wincon 3.0.11, anyhow 1.0.104, anyrender 0.16.0, anyrender_vello_cpu 0.20.0, arbitrary 1.5.0, arrayvec 0.7.6, as-raw-xcb-connection 1.0.1, as-slice 0.2.1, ash 0.38.0+1.3.281, async-broadcast 0.7.2, async-recursion 1.2.0, async-trait 0.1.92, backtrace 0.3.77, base64 0.22.1, base64 0.23.1, bit_field 0.10.4, bitflags 2.13.2, block-buffer 0.10.4, block-buffer 0.12.1, block-padding 0.4.2, bon 3.9.3, bon-macros 3.9.3, borsh 1.8.1, brotlic 0.8.4, brotlic-sys 0.2.5, bumpalo 3.20.3, by_address 1.2.1, camino 1.2.6, cbc 0.2.1, cc 1.2.57, cfg-if 1.0.4, chacha20 0.10.2, chromiumoxide_cdp 0.9.1, chromiumoxide_pdl 0.9.1, chromiumoxide_types 0.9.1, chrono 0.4.45, cipher 0.5.2, clap 4.6.0, clap_builder 4.6.0, clap_derive 4.6.0, clap_lex 1.1.0, cmake 0.1.58, cobs 0.3.0, colorchoice 1.0.5, const-random 0.1.18, const-random-macro 0.1.16, content-security-policy 0.9.0, cookie 0.18.1, core-foundation 0.10.0, core-foundation-sys 0.8.7, core-graphics 0.24.0, core-graphics-types 0.2.0, core-graphics2 0.5.2, core-text 21.0.0, core-video 0.5.2, cpubits 0.1.1, cpufeatures 0.2.17, cpufeatures 0.3.0, crc32fast 1.5.0, critical-section 1.2.0, crossbeam-channel 0.5.17, crossbeam-deque 0.8.6, crossbeam-epoch 0.9.21, crossbeam-queue 0.3.14, crossbeam-utils 0.8.23, crypto-common 0.1.7, crypto-common 0.2.2, cxx 1.0.199, cxx-build 1.0.199, cxxbridge-cmd 1.0.199, cxxbridge-flags 1.0.199, cxxbridge-macro 1.0.199, data-url 0.3.2, debug_timer 0.1.3, deranged 0.5.8, digest 0.10.7, digest 0.11.3, diplomat 0.16.1, diplomat-runtime 0.16.0, diplomat_core 0.16.1, dirs 5.0.1, dirs-sys 0.4.1, displaydoc 0.2.5, document-features 0.2.12, dtoa 1.0.11, dyn-clone 1.0.20, ecb 0.2.1, either 1.15.0, embedded-io 0.4.0, embedded-io 0.6.1, enumflags2 0.7.12, enumflags2_derive 0.7.12, enumn 0.1.14, erased-serde 0.4.11, errno 0.3.14, etagere 0.3.1, euclid 0.22.14, fdeflate 0.3.7, find-msvc-tools 0.1.9, fixedbitset 0.5.9, flate2 1.1.11, font-types 0.12.7, form_urlencoded 1.2.2, form_urlencoded 1.2.3, futures 0.3.32, futures-channel 0.3.32, futures-concurrency 7.7.1, futures-core 0.3.34, futures-executor 0.3.32, futures-io 0.3.34, futures-macro 0.3.32, futures-sink 0.3.32, futures-task 0.3.32, futures-util 0.3.32, getrandom 0.2.17, getrandom 0.3.4, getrandom 0.4.3, gif 0.14.2, gimli 0.34.0, glam 0.30.10, glob 0.3.3, gpu-allocator 0.28.0, gpu-descriptor 0.3.2, gpu-descriptor-types 0.2.0, half 2.7.1, hash32 0.3.1, hashbrown 0.14.5, hashbrown 0.15.5, hashbrown 0.16.1, hashbrown 0.17.1, hashlink 0.12.2, heapless 0.9.4, heck 0.4.1, heck 0.5.0, hermit-abi 0.5.2, hex 0.4.3, hickory-proto 0.26.4, hkdf 0.13.0, hmac 0.13.0, home 0.5.12, html5ever 0.40.1, http 1.6.0, httparse 1.10.1, httpdate 1.0.3, hybrid-array 0.4.14, iana-time-zone 0.1.65, iana-time-zone-haiku 0.1.2, idna 1.1.0, image 0.25.10, image-webp 0.2.4, image_filters_types 0.1.0, inout 0.2.2, inventory 0.3.25, io-surface 0.16.1, ipnet 2.12.3, is_terminal_polyfill 1.70.2, itertools 0.13.0, itertools 0.14.0, itoa 1.0.17, jni 0.22.4, jni-macros 0.22.4, jni-sys 0.3.1, jni-sys 0.4.1, jni-sys-macros 0.4.1, jobserver 0.1.34, js-sys 0.3.106, krilla 0.8.2, lazy_static 1.5.0, libc 0.2.191, libjpeg-turbo-rs 0.9.0, libz-sys 1.1.33, link-cplusplus 1.0.12, litrs 1.0.0, lock_api 0.4.14, lock_api 0.5.0, log 0.4.29, lyon 1.0.19, lyon_algorithms 1.0.22, lyon_geom 1.0.20, lyon_path 1.0.19, lyon_tessellation 1.0.23, malloc_size_of_derive 0.1.3, markup5ever 0.40.0, markup5ever_rcdom 0.40.1+unofficial, md-5 0.11.0, memfd 0.6.6, memmap2 0.9.11, metal 0.33.0, mime 0.3.17, multiversion 0.8.1, multiversion-macros 0.8.1, naga 24.0.0, naga 29.0.4, naga 30.0.2, naga 31.0.1, naga-types 30.0.2, naga-types 31.0.1, ndk-sys 0.6.0+11769913, nonmax 0.5.5, num 0.4.3, num-bigint 0.4.6, num-complex 0.4.6, num-conv 0.2.2, num-derive 0.4.2, num-integer 0.1.46, num-iter 0.1.46, num-rational 0.4.2, num-traits 0.2.19, num_cpus 1.17.0, num_threads 0.1.7, once_cell 1.21.4, once_cell_polyfill 1.70.2, ordered-stream 0.2.0, palette 0.7.7, palette_derive 0.7.7, palette_math 0.7.7, parking_lot 0.12.5, parking_lot 0.13.0, parking_lot_core 0.10.0, parking_lot_core 0.9.12, paste 1.0.15, pastey 0.1.1, pastey 0.2.3, pathfinder_simd 0.5.6, pbkdf2 0.13.0, pdf-writer 0.15.0, percent-encoding 2.3.2, pin-utils 0.1.0, piper 0.2.5, pkg-config 0.3.32, png 0.18.1, polycool 0.4.0, postcard 1.2.0, powerfmt 0.2.0, ppv-lite86 0.2.21, presser 0.3.1, prettyplease 0.2.37, proc-macro-crate 3.5.0, proc-macro2 1.0.107, profiling 1.0.18, profiling-procmacros 1.0.18, proptest 1.12.0, proptest-macro 0.6.0, quote 1.0.47, rand 0.10.3, rand 0.8.8, rand 0.9.5, rand_chacha 0.3.1, rand_chacha 0.9.0, rand_core 0.10.1, rand_core 0.6.4, rand_core 0.9.5, rand_xorshift 0.5.0, range-alloc 0.1.5, raw-window-metal 1.1.0, rayon 1.11.0, rayon-core 1.13.0, rcgen 0.13.2, read-fonts 0.41.0, read-fonts 0.47.0, ref-cast 1.0.27, ref-cast-impl 1.0.27, regex 1.12.3, regex-automata 0.4.14, regex-lite 0.1.9, regex-syntax 0.8.10, renderdoc-sys 1.1.0, roxmltree 0.20.0, roxmltree 0.21.2, rustc_version 0.4.1, rustls-pki-types 1.14.0, rustversion 1.0.23, scopeguard 1.2.0, scratch 1.0.9, semver 1.0.27, seq-macro 0.3.6, serde 1.0.228, serde_bytes 0.11.19, serde_core 1.0.228, serde_derive 1.0.228, serde_derive_internals 0.30.0, serde_json 1.0.149, serde_path_to_error 0.1.20, serde_repr 0.1.21, serde_spanned 1.1.1, servo_arc 0.5.0, sha1 0.10.6, sha2 0.10.9, sha2 0.11.0, shake 0.1.0, shlex 1.3.0, shlex 2.0.1, signal-hook-registry 1.4.8, simdutf8 0.1.5, skrifa 0.44.0, skrifa 0.50.0, smallbitvec 2.6.1, smallvec 1.16.6, smol_str 0.3.7, snafu 0.8.9, snafu-derive 0.8.9, socket2 0.6.5, sponge-cursor 0.1.0, stable_deref_trait 1.2.1, static_assertions 1.1.0, string_cache 0.11.0, string_cache_codegen 0.11.2, stylo_malloc_size_of 0.22.0, subsetter 0.2.6, syn 2.0.117, syn 3.0.10, target-features 0.1.6, tauri-winrt-notification 0.7.3, tempfile 3.27.0, temporal_capi 0.2.6, temporal_rs 0.2.6, tendril 0.5.0, thin-vec 0.2.21, thiserror 1.0.69, thiserror 2.0.21, thiserror-impl 1.0.69, thiserror-impl 2.0.21, thread_local 1.1.9, time 0.3.55, time-core 0.1.9, time-macros 0.2.32, timezone_provider 0.2.6, tokio-rustls 0.26.4, toml 1.1.4+spec-1.1.0, toml_datetime 1.1.1+spec-1.1.0, toml_edit 0.25.15+spec-1.1.0, toml_parser 1.1.3+spec-1.1.0, toml_writer 1.1.2+spec-1.1.0, tungstenite 0.28.0, typeid 1.0.3, typenum 1.20.1, unarray 0.1.4, unicase 2.9.0, unicode-bidi 0.3.18, unicode-normalization 0.1.25, unicode-script 0.5.8, unicode-segmentation 1.13.2, unicode-width 0.1.14, unicode-width 0.2.2, unicode-xid 0.2.6, url 2.5.8, utf-8 0.7.6, v8x 149.4.0-rc.4, vergen 10.0.2, vergen-gitcl 10.0.2, vergen-lib 10.0.2, wasm-bindgen 0.2.129, wasm-bindgen-futures 0.4.79, wasm-bindgen-macro 0.2.129, wasm-bindgen-macro-support 0.2.129, wasm-bindgen-shared 0.2.129, web-sys 0.3.106, web-time 1.1.0, web_atoms 0.3.0, weezl 0.1.12, weezl 0.2.1, wgpu 29.0.4, wgpu-core 29.0.4, wgpu-core 31.0.1, wgpu-core-deps-apple 29.0.4, wgpu-core-deps-apple 31.0.1, wgpu-core-deps-emscripten 29.0.4, wgpu-core-deps-linux-android-bsd 31.0.1, wgpu-core-deps-wasm 29.0.4, wgpu-core-deps-windows 31.0.1, wgpu-core-deps-windows-linux-android 29.0.4, wgpu-core-remote 31.0.1, wgpu-core-remote-types 31.0.1, wgpu-hal 29.0.4, wgpu-hal 31.0.1, wgpu-naga-bridge 29.0.4, wgpu-naga-bridge 31.0.1, wgpu-sync 31.0.1, wgpu-types 29.0.4, wgpu-types 31.0.1, widestring 1.2.1, windows 0.61.3, windows 0.62.2, windows-collections 0.2.0, windows-collections 0.3.2, windows-core 0.57.0, windows-core 0.61.2, windows-core 0.62.2, windows-future 0.2.1, windows-future 0.3.2, windows-implement 0.57.0, windows-implement 0.60.2, windows-interface 0.57.0, windows-interface 0.59.3, windows-link 0.1.3, windows-link 0.2.1, windows-numerics 0.2.0, windows-numerics 0.3.1, windows-registry 0.6.1, windows-result 0.1.2, windows-result 0.3.4, windows-result 0.4.1, windows-strings 0.4.2, windows-strings 0.5.1, windows-sys 0.48.0, windows-sys 0.52.0, windows-sys 0.61.2, windows-targets 0.48.5, windows-targets 0.52.6, windows-threading 0.1.0, windows-threading 0.2.1, windows-version 0.1.7, windows_aarch64_gnullvm 0.48.5, windows_aarch64_gnullvm 0.52.6, windows_aarch64_msvc 0.48.5, windows_aarch64_msvc 0.52.6, windows_i686_gnu 0.48.5, windows_i686_gnu 0.52.6, windows_i686_gnullvm 0.52.6, windows_i686_msvc 0.48.5, windows_i686_msvc 0.52.6, windows_x86_64_gnu 0.48.5, windows_x86_64_gnu 0.52.6, windows_x86_64_gnullvm 0.48.5, windows_x86_64_gnullvm 0.52.6, windows_x86_64_msvc 0.48.5, windows_x86_64_msvc 0.52.6, write-fonts 0.50.0, x11rb 0.13.2, x11rb-protocol 0.13.2, xml5ever 0.40.1, xmp-writer 0.3.3, yasna 0.5.2, zed-font-kit 0.14.1-zed

**MIT** (240): aligned-vec 0.6.4, arg_enum_proc_macro 0.3.4, ashpd 0.14.3, av-scenechange 0.14.1, axum 0.8.8, axum-core 0.5.6, block 0.1.6, block2 0.5.1, block2 0.6.2, boxed_error 0.2.3, built 0.8.1, bytes 1.12.2, calloop 0.14.5, calloop-wayland-source 0.4.1, castaway 0.2.4, cfg_aliases 0.2.2, cidr 0.3.2, color_quant 1.1.0, combine 4.6.10, compact-enc-det 0.1.0, compact-enc-det-sys 0.1.0, compact_str 0.9.0, convert_case 0.10.0, convert_case 0.11.0, core_maths 0.1.1, cow-utils 0.1.3, crunchy 0.2.4, curl 0.4.51, curl-sys 0.4.91+curl-8.23.0, darling 0.20.11, darling 0.21.3, darling_core 0.20.11, darling_core 0.21.3, darling_macro 0.20.11, darling_macro 0.21.3, data-encoding 2.10.0, deno_error 0.7.1, deno_error_macro 0.7.1, deno_v8 0.6.0, derive-new 0.7.0, derive_more 2.1.1, derive_more-impl 2.1.1, dlib 0.5.3, embed-resource 3.0.12, endi 1.1.1, equator 0.4.2, equator-macro 0.4.2, errno-dragonfly 0.1.2, fax 0.2.7, filedescriptor 0.8.3, float-cmp 0.9.0, float_next_after 1.0.0, font8x8 0.3.1, fontconfig-parser 0.5.8, fontdb 0.24.0, freetype-sys 0.20.1, fs_extra 1.3.0, fslock 0.2.1, generic-array 0.14.7, h2 0.4.20, harfrust 0.12.0, http-body 1.0.1, http-body-util 0.1.3, hyper 1.8.1, hyper-util 0.1.20, imagesize 0.14.0, imagesize 0.15.0, import_map 0.25.0, integer-encoding 3.0.4, interpolate_name 0.2.4, is-docker 0.2.0, is-wsl 0.4.0, libm 0.2.16, libredox 0.1.25, libsqlite3-sys 0.41.0, libwebp-sys 0.14.5, loop9 0.1.5, lopdf 0.45.0, malloc_buf 0.0.6, matchers 0.2.0, maybe-rayon 0.1.1, memoffset 0.9.1, mio 1.2.0, netscape-cookie-file-parser 0.3.0, new_debug_unreachable 1.0.6, nom 7.1.3, nom 8.0.0, noop_proc_macro 0.3.0, nu-ansi-term 0.50.3, objc 0.2.7, objc-sys 0.3.5, objc2 0.5.3, objc2 0.6.5, objc2-app-kit 0.2.2, objc2-core-data 0.2.2, objc2-core-image 0.2.2, objc2-encode 4.1.0, objc2-foundation 0.2.2, objc2-foundation 0.3.2, objc2-metal 0.2.2, objc2-quartz-core 0.2.2, oo7 0.7.3, open 5.4.5, openssl-sys 0.9.117, ordered-float 5.4.0, owo-colors 4.3.0, oxc_allocator 0.127.0, oxc_ast 0.127.0, oxc_ast_macros 0.127.0, oxc_ast_visit 0.127.0, oxc_data_structures 0.127.0, oxc_diagnostics 0.127.0, oxc_ecmascript 0.127.0, oxc_estree 0.127.0, oxc_index 4.1.0, oxc_parser 0.127.0, oxc_regular_expression 0.127.0, oxc_span 0.127.0, oxc_str 0.127.0, oxc_syntax 0.127.0, parley_emoji 0.11.0, parley_emoji 0.12.0, pem 3.0.6, phf 0.13.1, phf 0.14.0, phf_codegen 0.14.0, phf_generator 0.13.1, phf_generator 0.14.0, phf_macros 0.13.1, phf_macros 0.14.0, phf_shared 0.13.1, phf_shared 0.14.0, pico-args 0.5.0, postage 0.5.0, precomputed-hash 0.1.1, pulldown-cmark 0.13.4, pulldown-cmark-escape 0.11.0, quick-xml 0.41.0, redox_syscall 0.5.18, redox_syscall 0.9.5, redox_users 0.4.6, rgb 0.8.53, rsmpeg 0.18.0+ffmpeg.8.0, rsqlite-vfs 0.2.0, rusqlite 0.44.0, rusty-leveldb 4.0.1, rusty_ffmpeg 0.17.0+ffmpeg.8.1, sanitize-filename 0.6.0, schannel 0.1.29, schemars 1.2.3, schemars_derive 1.2.3, seahash 4.1.0, serde_v8 0.323.0, sharded-slab 0.1.7, simd-adler32 0.3.9, simd_helpers 0.1.0, slab 0.4.12, smawk 0.3.2, spin 0.10.1, spin 0.9.9, sqlite-wasm-rs 0.7.0, strck 1.0.0, strict-num 0.1.1, strsim 0.11.1, strum 0.26.3, strum 0.27.2, strum 0.28.0, strum_macros 0.26.4, strum_macros 0.27.2, strum_macros 0.28.0, synstructure 0.13.2, taffy 0.13.0, taffy 0.15.0, textwrap 0.16.2, tiff 0.11.3, tokio 1.54.2, tokio-macros 2.7.0, tokio-stream 0.1.18, tokio-tungstenite 0.28.0, tokio-util 0.7.18, tower 0.5.3, tower-layer 0.3.3, tower-service 0.3.3, tracing 0.1.44, tracing-attributes 0.1.31, tracing-core 0.1.36, tracing-log 0.2.0, tracing-subscriber 0.3.23, uds_windows 1.2.1, urlencoding 2.1.3, urlpattern 0.6.0, v8 158.1.0, valuable 0.1.1, void 1.0.2, vswhom 0.1.0, vswhom-sys 0.1.3, wasm_dep_analyzer 0.4.0, wayland-backend 0.3.17, wayland-client 0.31.15, wayland-cursor 0.31.14, wayland-protocols 0.32.13, wayland-protocols-plasma 0.3.12, wayland-protocols-wlr 0.3.12, wayland-scanner 0.31.11, wayland-sys 0.31.11, wgsl-rs 0.1.0-beta.6, wgsl-rs-ir 0.1.0-beta.6, wgsl-rs-macros 0.1.0-beta.6, which 6.0.3, winnow 1.0.4, winreg 0.56.0, winsafe 0.0.19, wuff 0.2.9, x11-clipboard 0.9.3, xcursor 0.3.11, xim-ctext 0.3.0, xim-parser 0.2.2, xkbcommon 0.8.0, xml-rs 0.8.29, xmlwriter 0.1.0, y4m 0.8.0, yeslogic-fontconfig-sys 6.0.1, zbus 5.19.0, zbus 6.5.0, zbus-lockstep 0.5.2, zbus-lockstep-macros 0.5.2, zbus_macros 5.19.0, zbus_macros 6.5.0, zbus_names 4.3.5, zbus_utils 6.1.0, zbus_xml 5.2.1, zcheapstr 1.4.0, zed-xim 0.4.0-zed, zgvariant 2.0.0, zgvariant_derive 2.0.0, zmij 1.0.21, zruntime 0.2.4, zvariant 5.15.1, zvariant_derive 5.15.1, zvariant_utils 4.2.0

**Apache-2.0 OR MIT** (112): addr2line 0.27.1, async-channel 2.5.0, async-executor 1.14.1, async-fs 2.2.0, async-io 2.6.0, async-lock 3.5.0, async-net 2.0.0, async-process 2.5.0, async-signal 0.2.14, async-task 4.7.1, atomic-waker 1.1.2, atspi 0.29.0, atspi-common 0.13.0, atspi-proxies 0.13.0, autocfg 1.5.0, base16ct 1.0.0, base64ct 1.8.3, bit-set 0.10.0, bit-set 0.11.1, bit-set 0.8.0, bit-set 0.9.1, bit-vec 0.10.2, bit-vec 0.8.0, bit-vec 0.9.1, blocking 1.7.0, charset 0.1.5, cmov 0.5.4, color 0.3.3, concurrent-queue 2.5.0, const-oid 0.10.2, crypto-bigint 0.7.12, ctor 1.0.14, ctutils 0.4.9, der 0.8.1, ed448 0.5.0, ed448-goldilocks 0.14.0-pre.15, elliptic-curve 0.14.1, equivalent 1.0.2, event-listener 5.4.2, event-listener-strategy 0.5.4, fastrand 2.3.0, fearless_simd 1.3.0, fearless_simd_macros 0.1.0, fontique 0.11.0, fontique 0.12.0, futures-lite 2.6.1, glifo 0.6.0, hash2curve 0.14.0, idna_adapter 1.2.1, indexmap 2.14.2, keccak 0.2.2, kurbo 0.13.1, leak 0.1.2, linebender_resource_handle 0.1.1, link-section 0.19.4, linktime-proc-macro 0.2.3, multiversion_no_op 1.0.0, no_std_io2 0.9.4, object 0.40.0, parking 2.2.1, parlance 0.1.0, parlance 0.1.1, parley 0.11.0, parley 0.12.0, parley_data 0.11.0, parley_data 0.12.0, parley_engine 0.11.0, parley_engine 0.12.0, peniko 0.6.1, pin-project 1.2.0, pin-project-internal 1.2.0, pin-project-lite 0.2.19, pkcs8 0.11.0, polling 3.11.0, portable-atomic 1.15.0, portable-atomic-util 0.2.8, resvg 0.48.1, rustc-hash 2.1.1, sec1 0.8.1, serde_fmt 1.1.0, serdect 0.4.3, signature 3.0.0, simd_cesu8 1.2.1, simplecss 0.2.2, smol 2.0.2, spki 0.8.0, sval 2.22.0, sval_buffer 2.22.0, sval_dynamic 2.22.0, sval_fmt 2.22.0, sval_json 2.22.0, sval_nested 2.22.0, sval_ref 2.22.0, sval_serde 2.22.0, svgtypes 0.16.1, swash 0.2.10, usvg 0.48.1, utf8_iter 1.0.4, utf8parse 0.2.2, uuid 1.23.1, value-bag 1.14.1, value-bag-serde1 1.14.1, value-bag-sval2 1.14.1, vello_common 0.5.0, vello_cpu 0.5.0, vte 0.14.1, waker-fn 1.2.0, x448 0.14.0-pre.12, yazi 0.2.2, zeno 0.3.3, zeroize 1.9.2, zeroize_derive 1.5.0

**MIT/Apache-2.0** (56): bitstream-io 4.10.0, core_detect 1.0.0, coreaudio-rs 0.14.2, derive_setters 0.1.9, downcast-rs 1.2.1, errno 0.2.8, etagere 0.2.15, fallible-iterator 0.3.0, fallible-streaming-iterator 0.1.9, ff 0.14.0, foreign-types 0.3.2, foreign-types 0.5.0, foreign-types-macros 0.2.4, foreign-types-shared 0.1.1, foreign-types-shared 0.3.1, fs2 0.4.3, group 0.14.0, guillotiere 0.7.0, gzip-header 1.0.0, http-auth 0.1.10, ident_case 1.0.1, khronos-egl 6.0.0, libnghttp2-sys 0.1.13+1.68.1, mac-notification-sys 0.6.15, minimal-lexical 0.2.1, notify-rust 4.17.0, num-bigint-dig 0.9.1, openssl-macros 0.1.1, openssl-probe 0.1.6, pathfinder_geometry 0.5.1, psl-types 2.0.11, qoi 0.4.1, quick-error 1.2.3, quick-error 2.0.1, rangemap 1.8.0, rustc-demangle 0.1.28, rusty-fork 0.3.1, scoped-tls 1.0.1, serde_urlencoded 0.7.1, siphasher 1.0.2, stringprep 0.1.5, svg_fmt 0.4.5, tikv-jemalloc-sys 0.7.1+5.3.1-0-g81034ce1f1373e37dc865038e1bc8eeecf559ce8, tikv-jemallocator 0.7.0, unicode-properties 0.1.4, unicode-vo 0.1.0, v_escape-base 0.1.0, v_htmlescape 0.17.0, vcpkg 0.2.15, version_check 0.9.5, wait-timeout 0.2.1, winapi 0.3.9, winapi-i686-pc-windows-gnu 0.4.0, winapi-x86_64-pc-windows-gnu 0.4.0, wio 0.2.2, xmlparser 0.13.6

**Apache-2.0** (37): approx 0.5.1, borsh-derive 1.8.1, calendrical_calculations 0.2.4, clang-sys 1.8.1, codespan-reporting 0.11.1, codespan-reporting 0.13.1, gethostname 1.1.0, gl_generator 0.14.0, glutin_wgl_sys 0.6.1, gpui-ce 0.4.0, gpui_ce_apple 0.4.0, gpui_ce_collections 0.4.0, gpui_ce_derive_refineable 0.4.0, gpui_ce_linux 0.4.0, gpui_ce_macos 0.4.0, gpui_ce_macros 0.4.0, gpui_ce_media 0.4.0, gpui_ce_parley 0.4.0, gpui_ce_platform 0.4.0, gpui_ce_refineable 0.4.0, gpui_ce_render 0.4.0, gpui_ce_scheduler 0.4.0, gpui_ce_shared_string 0.4.0, gpui_ce_sum_tree 0.4.0, gpui_ce_util 0.4.0, gpui_ce_web 0.4.0, gpui_ce_wgpu 0.4.0, gpui_ce_windows 0.4.0, khronos_api 3.1.0, openssl 0.10.80, oxc-miette 2.7.1, oxc-miette-derive 2.7.1, spirv 0.4.0+sdk-1.4.341.0, sync_wrapper 1.0.2, unicode-case-mapping 1.0.0, unicode-linebreak 0.1.5, wildcard 0.3.0

**Unicode-3.0** (27): icu_calendar 2.3.0, icu_calendar_data 2.3.0, icu_collections 2.3.0, icu_locale_core 2.3.0, icu_locale_fallback 2.3.0, icu_locale_fallback_data 2.3.0, icu_normalizer 2.3.0, icu_normalizer_data 2.3.0, icu_properties 2.3.0, icu_properties_data 2.3.0, icu_provider 2.3.1, icu_segmenter 2.3.0, icu_segmenter_data 2.3.0, ixdtf 0.6.4, litemap 0.8.1, potential_utf 0.1.4, resb 0.1.2, tinystr 0.8.4, writeable 0.6.4, yoke 0.8.3, yoke-derive 0.8.2, zerofrom 0.1.6, zerofrom-derive 0.1.6, zerotrie 0.2.5, zerovec 0.11.8, zerovec-derive 0.11.6, zoneinfo64 0.3.0

**MPL-2.0** (21): app_units 0.7.8, cssparser 0.38.0, cssparser-macros 0.7.0, dtoa-short 0.3.5, dwrote 0.11.5, option-ext 0.2.0, selectors 0.41.0, stylo 0.22.0, stylo_atoms 0.22.0, stylo_derive 0.22.0, stylo_dom 0.22.0, stylo_static_prefs 0.22.0, stylo_traits 0.22.0, symphonia 0.6.1, symphonia-codec-aac 0.6.1, symphonia-common 0.6.1, symphonia-core 0.6.1, symphonia-metadata 0.6.1, to_shmem 0.6.0, to_shmem_derive 0.2.0, uluru 3.1.0

**Zlib OR Apache-2.0 OR MIT** (19): bytemuck 1.25.2, bytemuck_derive 1.12.0, dispatch2 0.3.1, objc2-app-kit 0.3.2, objc2-audio-toolbox 0.3.2, objc2-core-audio 0.3.2, objc2-core-audio-types 0.3.2, objc2-core-foundation 0.3.2, objc2-core-graphics 0.3.2, objc2-core-location 0.3.2, objc2-core-media 0.3.2, objc2-core-text 0.3.2, objc2-core-video 0.3.2, objc2-io-surface 0.3.2, objc2-metal 0.3.2, objc2-quartz-core 0.3.2, objc2-screen-capture-kit 0.3.2, objc2-user-notifications 0.3.2, tinyvec 1.12.0

**BSD-3-Clause** (14): alloc-no-stdlib 2.0.4, alloc-stdlib 0.2.4, avif-serialize 0.8.9, bindgen 0.70.1, bindgen 0.72.1, bindgen 0.73.2, exr 1.74.3, lebe 0.5.3, ravif 0.13.0, sha1_smol 1.0.1, snap 1.1.2, subtle 2.6.1, tiny-skia 0.12.0, tiny-skia-path 0.12.0

**Apache-2.0/MIT** (10): atomic 0.5.3, atomic_refcell 0.1.13, cexpr 0.6.0, console_error_panic_hook 0.1.7, crc32c 0.6.8, flume 0.11.1, pollster 0.2.5, pollster 0.4.0, rustc-hash 1.1.0, strip-ansi-escapes 0.2.1

**MIT OR Apache-2.0 OR Zlib** (7): glow 0.17.0, raw-window-handle 0.6.2, tinyvec_macros 0.1.1, xkeysym 0.2.1, zune-core 0.5.3, zune-inflate 0.2.54, zune-jpeg 0.5.15

**Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT** (7): linux-raw-sys 0.12.1, linux-raw-sys 0.4.15, rustix 0.38.44, rustix 1.1.6, wasi 0.11.1+wasi-snapshot-preview1, wasip2 1.0.2+wasi-0.2.9, wit-bindgen 0.51.0

**Unlicense OR MIT** (6): aho-corasick 1.1.4, byteorder 1.5.0, byteorder-lite 0.1.0, memchr 2.8.0, termcolor 1.4.1, winapi-util 0.1.11

**Zlib** (5): foldhash 0.1.5, foldhash 0.2.0, nanorand 0.7.0, slotmap 1.1.1, zlib-rs 0.6.10

**BSD-2-Clause** (4): arrayref 0.3.9, av1-grain 0.2.5, rav1e 0.8.1, v_frame 0.3.9

**MIT / Apache-2.0** (3): cgl 0.3.2, float-ord 0.3.2, leaky-cow 0.1.1

**ISC** (3): libloading 0.8.9, rustls-webpki 0.103.15, untrusted 0.9.0

**CC0-1.0** (2): hexf-parse 0.2.1, tiny-keccak 2.0.2

**Apache-2.0 OR MIT OR Zlib** (2): macro_rules_attribute 0.2.3, macro_rules_attribute-proc_macro 0.2.3

**MIT OR Zlib OR Apache-2.0** (2): miniz_oxide 0.8.9, miniz_oxide 0.9.1

**BSD-3-Clause OR Apache-2.0** (2): moxcms 0.8.1, pxfm 0.1.30

**MIT OR Apache-2.0 OR LGPL-2.1-or-later** (2): r-efi 5.3.0, r-efi 6.0.0

**Unlicense/MIT** (2): same-file 1.0.6, walkdir 2.5.0

**(MIT OR Apache-2.0) AND Unicode-3.0** (2): unicode-id-start 1.4.0, unicode-ident 1.0.24

**BSD-2-Clause OR Apache-2.0 OR MIT** (2): zerocopy 0.8.46, zerocopy-derive 0.8.46

**0BSD OR MIT OR Apache-2.0** (1): adler2 2.0.1

**ISC AND (Apache-2.0 OR ISC)** (1): aws-lc-rs 1.18.2

**ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0)** (1): aws-lc-sys 0.46.0

**BSD-3-Clause/MIT** (1): brotli-decompressor 5.0.3

**MIT OR 0BSD** (1): content_disposition 0.4.0

**Apache-2.0 WITH LLVM-exception OR BSL-1.0** (1): dragonbox_ecma 0.1.12

**CC0-1.0 OR MIT-0 OR Apache-2.0** (1): dunce 1.0.5

**(Apache-2.0 OR MIT) AND BSD-3-Clause** (1): encoding_rs 0.8.44

**Apache-2.0 / MIT** (1): fnv 1.0.7

**CC0-1.0 OR Apache-2.0** (1): imgref 1.12.3

**(MIT OR Apache-2.0) AND NCSA** (1): libfuzzer-sys 0.4.13

**BSD-2-Clause OR MIT OR Apache-2.0** (1): mach2 0.5.0

**MIT AND BSD-3-Clause** (1): matchit 0.8.4

**Apache-2.0 AND ISC** (1): ring 0.17.14

**Apache-2.0 OR ISC OR MIT** (1): rustls 0.23.45

**Apache-2.0 OR BSL-1.0** (1): ryu 1.0.23

**MIT OR Apache-2.0 OR MPL-2.0** (1): stylo_taffy 0.3.0-beta.4

**WTFPL** (1): typed-num 0.3.0

**not on crates.io: see its repository** (1): v_xmlescape 0.1.0
