cmake_minimum_required(VERSION 3.15)
project(WindTsf)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# 静态链接 MSVC CRT(/MT):DLL 自包含,目标机无需安装 VC++ 运行库。
# TSF DLL 会被注入任意第三方宿主进程,动态 CRT(/MD)会新增 VCRUNTIME140/MSVCP140
# 依赖 —— 在未装运行库的宿主里等同"加载失败"。发布产物必须保持零外部运行库依赖
# (与旧交叉编译产物一致)。需 CMake ≥3.15 的 CMP0091(本文件 minimum 3.15 → 默认 NEW)。
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

# Debug variant option: builds with separate CLSID/pipe names for coexistence
option(WIND_DEV_VARIANT "Build debug variant with separate CLSID/pipe names" OFF)

# Windows on ARM: `-A ARM64` 产出 ARM64 实现 DLL wind_tsf_arm64[_dev].dll(架构段在前、变体段在后)。
# 它不能直接注册: ARM64 与 x64 进程共用一份 64 位 InprocServer32, 注册的是 ARM64X 纯转发器
# wind_tsf[_dev].dll (见 forwarder/CMakeLists.txt)。x64 / x86 的目标名与产物不受影响。
if(MSVC_CXX_ARCHITECTURE_ID STREQUAL "ARM64")
    set(WIND_TSF_ARCH_SUFFIX "_arm64")
else()
    set(WIND_TSF_ARCH_SUFFIX "")
endif()

if(WIND_DEV_VARIANT)
    add_definitions(-DWIND_DEV_VARIANT)
    set(TSF_TARGET_NAME "wind_tsf${WIND_TSF_ARCH_SUFFIX}_dev")
else()
    set(TSF_TARGET_NAME "wind_tsf${WIND_TSF_ARCH_SUFFIX}")
endif()

# 版本信息（由构建脚本通过 -D 传入，默认为开发版本）
if(NOT DEFINED APP_VERSION_MAJOR)
    set(APP_VERSION_MAJOR 0)
endif()
if(NOT DEFINED APP_VERSION_MINOR)
    set(APP_VERSION_MINOR 0)
endif()
if(NOT DEFINED APP_VERSION_PATCH)
    set(APP_VERSION_PATCH 0)
endif()
if(NOT DEFINED APP_VERSION_BUILD)
    set(APP_VERSION_BUILD 0)
endif()
if(NOT DEFINED APP_VERSION_STR)
    set(APP_VERSION_STR "${APP_VERSION_MAJOR}.${APP_VERSION_MINOR}.${APP_VERSION_PATCH}")
endif()
# 从模板生成版本资源文件
configure_file(
    ${CMAKE_SOURCE_DIR}/res/version.rc.in
    ${CMAKE_BINARY_DIR}/version.rc
    @ONLY
)

# 设置输出目录（对多配置生成器也生效）
if(WIND_DEV_VARIANT)
    set(TSF_OUTPUT_DIR ${CMAKE_SOURCE_DIR}/../build_dev)
else()
    set(TSF_OUTPUT_DIR ${CMAKE_SOURCE_DIR}/../build)
endif()
# ARM64 包把三份实现 + 转发器装进 build[_dev]_arm64/, 不能落进 x64 的 build[_dev]/(会覆盖其 wind_tsf.dll)。
# 构建脚本经该变量改道; 缺省不传, x64 / x86 行为不变。
if(WIND_TSF_OUTPUT_DIR)
    set(TSF_OUTPUT_DIR "${WIND_TSF_OUTPUT_DIR}")
endif()
set(CMAKE_RUNTIME_OUTPUT_DIRECTORY ${TSF_OUTPUT_DIR})
set(CMAKE_LIBRARY_OUTPUT_DIRECTORY ${TSF_OUTPUT_DIR})

# 对于多配置生成器（如 Visual Studio），显式设置每个配置的输出目录
foreach(CONFIG ${CMAKE_CONFIGURATION_TYPES})
    string(TOUPPER ${CONFIG} CONFIG_UPPER)
    set(CMAKE_RUNTIME_OUTPUT_DIRECTORY_${CONFIG_UPPER} ${TSF_OUTPUT_DIR})
    set(CMAKE_LIBRARY_OUTPUT_DIRECTORY_${CONFIG_UPPER} ${TSF_OUTPUT_DIR})
endforeach()

# 添加头文件目录
include_directories(${CMAKE_SOURCE_DIR}/include)
include_directories(${CMAKE_SOURCE_DIR}/src)

# Source files
set(SOURCES
    src/dllmain.cpp
    src/Globals.cpp
    src/ClassFactory.cpp
    src/Register.cpp
    src/TextService.cpp
    src/KeyEventSink.cpp
    src/IPCClient.cpp
    src/LangBarItemButton.cpp
    src/IconShmReader.cpp
    src/CaretEditSession.cpp
    src/DisplayAttributeInfo.cpp
    src/HotkeyManager.cpp
    src/HostWindow.cpp
    src/FileLogger.cpp
    src/InstallPaths.cpp
)

# Resource files (icon + version info)
set(RESOURCE_FILES
    ${CMAKE_SOURCE_DIR}/res/resource.rc
    ${CMAKE_BINARY_DIR}/version.rc
)

# 创建 DLL
add_library(${TSF_TARGET_NAME} SHARED ${SOURCES} ${RESOURCE_FILES})

# 注意：库通过源文件中的 #pragma comment 链接

# 添加预处理器定义
target_compile_definitions(${TSF_TARGET_NAME} PRIVATE
    UNICODE
    _UNICODE
    _WINDOWS
    _USRDLL
)

# 添加编译选项
#
# 警告级别与 Makefile(clang 交叉编译)那条路径保持同一口径, 见 wind_tsf/Makefile 的 WARNFLAGS。
# 两条路径此前不一致: 这里 /W3、那里一个 -W 都没有, 于是 CI 对 C++ 警告实际上是全盲的。
target_compile_options(${TSF_TARGET_NAME} PRIVATE
    /utf-8   # 使用 UTF-8 编码
    /W4      # 警告级别4
    /wd4100  # 未引用的形参: COM 接口与系统回调(DllMain/ITfKeyEventSink/ITfLangBarItem 等)
             # 签名由接口定义, 用不到的参数是常态而非漏用。全仓 23 处已逐一核对确认。
)

# 从模板生成模块定义文件（LIBRARY 名称随 TSF_TARGET_NAME 变化）
configure_file(
    ${CMAKE_SOURCE_DIR}/wind_tsf.def.in
    ${CMAKE_BINARY_DIR}/${TSF_TARGET_NAME}.def
    @ONLY
)
target_sources(${TSF_TARGET_NAME} PRIVATE ${CMAKE_BINARY_DIR}/${TSF_TARGET_NAME}.def)

# ── ARM64X 纯转发器(仅 ARM64 配置、显式开启; 默认 OFF, 不影响任何现有目标)──────────
option(WIND_TSF_ARM64_FORWARDER "Build the Arm64X pure forwarder (ARM64 only)" OFF)
if(WIND_TSF_ARM64_FORWARDER)
    if(NOT MSVC_CXX_ARCHITECTURE_ID STREQUAL "ARM64")
        message(FATAL_ERROR "WIND_TSF_ARM64_FORWARDER 只能配合 -A ARM64 使用")
    endif()
    add_subdirectory(forwarder)
endif()

# ── 单元测试（默认 OFF，不影响 DLL 构建）───────────────────────────────────
#
# 目前有 SkipKeyTable、InstallerGuard 与 UiElementPolicy。本目录绝大多数代码与 TSF/COM 纠缠、测不动；
# 这三个是被刻意剥出来的纯逻辑（不含任何 Win32 头，时钟与进程存活由调用方传入），
# 所以能测。PairEngine、ClassifyInputKey 这类纯判据日后可照同一条路补进来。
#
# ⚠️ 覆盖边界：这里测的只是「判据」，不是「取数」。以 InstallerGuard 为例，
# ShouldBlockStart / ParseOwner / IsOlderThan 全覆盖，但 IPCClient.cpp 里真正读注册表、
# 开进程句柄的那半边（_InstallerGuardBlocks / IsOwnerAlive）一行也测不到——把
# ERROR_INVALID_PARAMETER 写成 ERROR_ACCESS_DENIED、把 KEY_WOW64_64KEY 去掉，
# 这里不会有任何一条变红。那半边只能上真机验，做法（2026-09-14 实跑过，8 个场景全过）：
# 把那两个函数用 sed 按行号从 IPCClient.cpp 机械抽成一个探针 exe（日志与类壳换掉，
# 代码原文不动），在 Windows 上摆出各种 HKLM\Software\<app>\InstallerRunning[Owner]
# 状态直接跑它。别手抄那两个函数——手抄的副本验的是副本。
#
# 本机跑（不需要 MSVC，msys2 的 g++ 即可，这是主要跑法）：
#   g++ -std=c++17 -Iwind_tsf/include -o skip_test wind_tsf/tests/skip_key_table_test.cpp && ./skip_test
# 经 CMake 跑（需 MSVC，本机无，未实跑；但 configure 阶段每次构建都会走到，语法错
# 误跑 dev.ps1 dm1 就会暴露）：
#   cmake -S wind_tsf -B build/tsf-tests -DWIND_TSF_TESTS=ON && cmake --build build/tsf-tests && ctest --test-dir build/tsf-tests
option(WIND_TSF_TESTS "Build wind_tsf unit tests" OFF)
if(WIND_TSF_TESTS)
    enable_testing()
    add_executable(skip_key_table_test tests/skip_key_table_test.cpp)
    target_include_directories(skip_key_table_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(skip_key_table_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME skip_key_table COMMAND skip_key_table_test)

    add_executable(uielement_policy_test tests/uielement_policy_test.cpp)
    target_include_directories(uielement_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(uielement_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME uielement_policy COMMAND uielement_policy_test)

    add_executable(host_band_policy_test tests/host_band_policy_test.cpp)
    target_include_directories(host_band_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(host_band_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME host_band_policy COMMAND host_band_policy_test)

    add_executable(pair_commit_policy_test tests/pair_commit_policy_test.cpp)
    target_include_directories(pair_commit_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(pair_commit_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME pair_commit_policy COMMAND pair_commit_policy_test)

    add_executable(caret_default_pos_policy_test tests/caret_default_pos_policy_test.cpp)
    target_include_directories(caret_default_pos_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(caret_default_pos_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME caret_default_pos_policy COMMAND caret_default_pos_policy_test)

    add_executable(imm_candidate_form_policy_test tests/imm_candidate_form_policy_test.cpp)
    target_include_directories(imm_candidate_form_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(imm_candidate_form_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME imm_candidate_form_policy COMMAND imm_candidate_form_policy_test)

    add_executable(toggle_tap_policy_test tests/toggle_tap_policy_test.cpp)
    target_include_directories(toggle_tap_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(toggle_tap_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME toggle_tap_policy COMMAND toggle_tap_policy_test)

    add_executable(ctrl_raw_policy_test tests/ctrl_raw_policy_test.cpp)
    target_include_directories(ctrl_raw_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(ctrl_raw_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME ctrl_raw_policy COMMAND ctrl_raw_policy_test)

    add_executable(host_click_policy_test tests/host_click_policy_test.cpp)
    target_include_directories(host_click_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(host_click_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME host_click_policy COMMAND host_click_policy_test)

    add_executable(host_menu_policy_test tests/host_menu_policy_test.cpp)
    target_include_directories(host_menu_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(host_menu_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME host_menu_policy COMMAND host_menu_policy_test)

    add_executable(host_pass_layer_policy_test tests/host_pass_layer_policy_test.cpp)
    target_include_directories(host_pass_layer_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(host_pass_layer_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME host_pass_layer_policy COMMAND host_pass_layer_policy_test)

    add_executable(host_frame_snapshot_test tests/host_frame_snapshot_test.cpp)
    target_include_directories(host_frame_snapshot_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(host_frame_snapshot_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME host_frame_snapshot COMMAND host_frame_snapshot_test)

    add_executable(editable_context_policy_test tests/editable_context_policy_test.cpp)
    target_include_directories(editable_context_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(editable_context_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME editable_context_policy COMMAND editable_context_policy_test)

    add_executable(focus_input_scope_policy_test tests/focus_input_scope_policy_test.cpp)
    target_include_directories(focus_input_scope_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(focus_input_scope_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME focus_input_scope_policy COMMAND focus_input_scope_policy_test)

    add_executable(passthrough_note_test tests/passthrough_note_test.cpp)
    target_include_directories(passthrough_note_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(passthrough_note_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME passthrough_note COMMAND passthrough_note_test)

    add_executable(observed_key_gate_test tests/observed_key_gate_test.cpp)
    target_include_directories(observed_key_gate_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(observed_key_gate_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME observed_key_gate COMMAND observed_key_gate_test)

    add_executable(number_key_policy_test tests/number_key_policy_test.cpp)
    target_include_directories(number_key_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(number_key_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME number_key_policy COMMAND number_key_policy_test)

    add_executable(space_key_policy_test tests/space_key_policy_test.cpp)
    target_include_directories(space_key_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(space_key_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME space_key_policy COMMAND space_key_policy_test)

    add_executable(hold_replay_policy_test tests/hold_replay_policy_test.cpp)
    target_include_directories(hold_replay_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(hold_replay_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME hold_replay_policy COMMAND hold_replay_policy_test)

    add_executable(ctrl_alt_cleanup_policy_test tests/ctrl_alt_cleanup_policy_test.cpp)
    target_include_directories(ctrl_alt_cleanup_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(ctrl_alt_cleanup_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME ctrl_alt_cleanup_policy COMMAND ctrl_alt_cleanup_policy_test)

    add_executable(deferred_composition_policy_test tests/deferred_composition_policy_test.cpp)
    target_include_directories(deferred_composition_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(deferred_composition_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME deferred_composition_policy COMMAND deferred_composition_policy_test)

    add_executable(composition_recover_policy_test tests/composition_recover_policy_test.cpp)
    target_include_directories(composition_recover_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(composition_recover_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME composition_recover_policy COMMAND composition_recover_policy_test)

    add_executable(focus_flip_policy_test tests/focus_flip_policy_test.cpp)
    target_include_directories(focus_flip_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(focus_flip_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME focus_flip_policy COMMAND focus_flip_policy_test)

    add_executable(service_ready_retry_policy_test tests/service_ready_retry_policy_test.cpp)
    target_include_directories(service_ready_retry_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(service_ready_retry_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME service_ready_retry_policy COMMAND service_ready_retry_policy_test)

    add_executable(candidate_hotkey_policy_test tests/candidate_hotkey_policy_test.cpp)
    target_include_directories(candidate_hotkey_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(candidate_hotkey_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME candidate_hotkey_policy COMMAND candidate_hotkey_policy_test)

    add_executable(installer_guard_test tests/installer_guard_test.cpp)
    target_include_directories(installer_guard_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(installer_guard_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME installer_guard COMMAND installer_guard_test)

    add_executable(loading_icon_test tests/loading_icon_test.cpp)
    target_include_directories(loading_icon_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(loading_icon_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME loading_icon COMMAND loading_icon_test)

    add_executable(composition_placeholder_test tests/composition_placeholder_test.cpp)
    target_include_directories(composition_placeholder_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(composition_placeholder_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME composition_placeholder COMMAND composition_placeholder_test)

    add_executable(multiline_commit_test tests/multiline_commit_test.cpp)
    target_include_directories(multiline_commit_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(multiline_commit_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME multiline_commit COMMAND multiline_commit_test)

    add_executable(ctrl_space_policy_test tests/ctrl_space_policy_test.cpp)
    target_include_directories(ctrl_space_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(ctrl_space_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME ctrl_space_policy COMMAND ctrl_space_policy_test)

    add_executable(forward_only_gate_policy_test tests/forward_only_gate_policy_test.cpp)
    target_include_directories(forward_only_gate_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(forward_only_gate_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME forward_only_gate_policy COMMAND forward_only_gate_policy_test)

    add_executable(window_title_policy_test tests/window_title_policy_test.cpp)
    target_include_directories(window_title_policy_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(window_title_policy_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME window_title_policy COMMAND window_title_policy_test)

    add_executable(smart_punct_prev_char_test tests/smart_punct_prev_char_test.cpp)
    target_include_directories(smart_punct_prev_char_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(smart_punct_prev_char_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME smart_punct_prev_char COMMAND smart_punct_prev_char_test)

    add_executable(input_sequence_char_test tests/input_sequence_char_test.cpp)
    target_include_directories(input_sequence_char_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(input_sequence_char_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME input_sequence_char COMMAND input_sequence_char_test)

    add_executable(forwarder_path_test tests/forwarder_path_test.cpp)
    target_include_directories(forwarder_path_test PRIVATE ${CMAKE_SOURCE_DIR}/include)
    if(MSVC)
        target_compile_options(forwarder_path_test PRIVATE /utf-8 /W4)
    endif()
    add_test(NAME forwarder_path COMMAND forwarder_path_test)
endif()
