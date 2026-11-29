# ARM64X 纯转发器 wind_tsf[_dev].dll —— 几乎没有代码, 只让加载器按进程位数转发到实现 DLL:
#   ARM64 进程      → wind_tsf_arm64[_dev].dll   (本构建树的 TSF_TARGET_NAME)
#   x64/ARM64EC 进程 → wind_tsf_x64[_dev].dll    (现有原生 MSVC x64 产物改名而来, 不重编)
# 导出是转发项, 导入库里必须有同名符号才能链过 (def 里加 PRIVATE 会 LNK2001), 故用 /ignore:4104 压掉「应为 PRIVATE」警告。
# 做法照 https://learn.microsoft.com/windows/arm/arm64x-build "Building an Arm64X pure forwarder DLL"。
# 仅由上层在 WIND_TSF_ARM64_FORWARDER=ON 且 -A ARM64 时引入; 用 cl/link 直接拼, 不经 add_library
# (CMake 没有 arm64x 机器类型的一等支持)。
#
# 产物落 ${WIND_TSF_FORWARDER_OUTPUT_DIR}(默认本构建树下 forwarder/out), 刻意不写 ../build[_dev]:
# 那里的 wind_tsf[_dev].dll 是 x64 构建的输出, 由打包流程决定改名与摆放顺序, 这里不去覆盖。

set(FWD_NAME "wind_tsf")
set(FWD_X64_IMPL "wind_tsf_x64")
if(WIND_DEV_VARIANT)
    set(FWD_NAME "wind_tsf_dev")
    set(FWD_X64_IMPL "wind_tsf_x64_dev")
endif()
set(FWD_ARM64_IMPL "${TSF_TARGET_NAME}")   # wind_tsf_arm64[_dev]

set(WIND_TSF_FORWARDER_OUTPUT_DIR "${CMAKE_CURRENT_BINARY_DIR}/out" CACHE PATH
    "ARM64X forwarder output directory")
set(FWD_WORK "${CMAKE_CURRENT_BINARY_DIR}/work")
file(MAKE_DIRECTORY "${FWD_WORK}" "${WIND_TSF_FORWARDER_OUTPUT_DIR}")

# 同一模板出两份 def: x64 转发到 *_x64 实现, ARM64 转发到 *_arm64 实现
set(FWD_IMPL "${FWD_X64_IMPL}")
configure_file(${CMAKE_CURRENT_LIST_DIR}/forwarder.def.in ${FWD_WORK}/${FWD_NAME}_x64.def @ONLY)
set(FWD_IMPL "${FWD_ARM64_IMPL}")
configure_file(${CMAKE_CURRENT_LIST_DIR}/forwarder.def.in ${FWD_WORK}/${FWD_NAME}_arm64.def @ONLY)

# link.exe / lib.exe 取编译器同目录那份(同为 ARM64 目标工具链); VS 生成器下 CMAKE_LINKER 不可靠。
get_filename_component(_cl_dir "${CMAKE_CXX_COMPILER}" DIRECTORY)
set(FWD_LINK "${_cl_dir}/link.exe")
set(FWD_LIB "${_cl_dir}/lib.exe")

set(FWD_DLL "${WIND_TSF_FORWARDER_OUTPUT_DIR}/${FWD_NAME}.dll")
add_custom_command(
    OUTPUT "${FWD_DLL}"
    # 1. 空 obj: 一个 ARM64, 一个 ARM64EC(转发器无代码, 内容为空)
    COMMAND "${CMAKE_CXX_COMPILER}" /nologo /c "/Fo${FWD_WORK}/empty_arm64.obj" "${CMAKE_CURRENT_LIST_DIR}/empty.cpp"
    COMMAND "${CMAKE_CXX_COMPILER}" /nologo /c /arm64EC "/Fo${FWD_WORK}/empty_x64.obj" "${CMAKE_CURRENT_LIST_DIR}/empty.cpp"
    # 2. 两份转发 def 各出一个导入库
    COMMAND "${FWD_LIB}" /nologo /ignore:4104 /machine:x64 "/def:${FWD_WORK}/${FWD_NAME}_x64.def" "/out:${FWD_WORK}/${FWD_NAME}_x64.lib"
    COMMAND "${FWD_LIB}" /nologo /ignore:4104 /machine:arm64 "/def:${FWD_WORK}/${FWD_NAME}_arm64.def" "/out:${FWD_WORK}/${FWD_NAME}_arm64.lib"
    # 3. 合成 ARM64X: x64 的 def 走 /def, ARM64 的走 /defArm64Native
    COMMAND "${FWD_LINK}" /nologo /ignore:4104 /dll /noentry /machine:arm64x
            "/defArm64Native:${FWD_WORK}/${FWD_NAME}_arm64.def" "/def:${FWD_WORK}/${FWD_NAME}_x64.def"
            "${FWD_WORK}/empty_arm64.obj" "${FWD_WORK}/empty_x64.obj"
            "/out:${FWD_DLL}"
            "${FWD_WORK}/${FWD_NAME}_x64.lib" "${FWD_WORK}/${FWD_NAME}_arm64.lib"
    DEPENDS empty.cpp forwarder.def.in
    COMMENT "Linking Arm64X pure forwarder ${FWD_NAME}.dll"
    VERBATIM
)
add_custom_target(wind_tsf_forwarder ALL DEPENDS "${FWD_DLL}")
