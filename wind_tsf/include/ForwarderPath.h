// Windows on ARM 的 COM 服务器路径推导：实现 DLL 路径 → ARM64X 纯转发器路径。
//
// ARM64 包里 InprocServer32 登记的必须是转发器（wind_tsf[_dev].dll），不能是实现 DLL
// （wind_tsf_arm64[_dev].dll / wind_tsf_x64[_dev].dll）：ARM64 与 x64 进程共用同一份 64 位登记，
// 实现 DLL 只能被同位数进程加载。regsvr32 无论走哪份实现，GetModuleFileName 拿到的都是实现路径，
// 所以注册时要由它推回转发器路径。
//
// 规则：只看文件名（目录里的 _arm64 等一概不动）；文件名为 `wind_tsf` + `_arm64`|`_x64`
// + 可选 `_dev` + `.dll`（大小写不敏感）时去掉架构段，其余路径原样返回。
// 现有 x64 / x86 产物名（wind_tsf[_dev].dll、wind_tsf_x86[_dev].dll）都不匹配 ⇒ 恒等。
//
// 本头文件刻意不含 Win32 头，好用 g++ 在 Linux 上单测（tests/forwarder_path_test.cpp）。
#pragma once

#include <cstddef>
#include <string>

namespace wind
{
namespace forwarder
{

namespace detail
{
inline wchar_t Lower(wchar_t c) { return (c >= L'A' && c <= L'Z') ? static_cast<wchar_t>(c + 32) : c; }

inline bool EqualsNoCase(const std::wstring& s, std::size_t pos, std::size_t len, const wchar_t* lit)
{
    std::size_t n = 0;
    while (lit[n] != L'\0') ++n;
    if (len != n || pos + len > s.size()) return false;
    for (std::size_t i = 0; i < n; ++i)
        if (Lower(s[pos + i]) != lit[i]) return false;
    return true;
}
} // namespace detail

/// 实现 DLL 路径 → 转发器路径；不是 ARM64 包的实现 DLL 名时原样返回。
inline std::wstring ResolveForwarderPath(const std::wstring& implPath)
{
    using namespace detail;
    std::size_t slash = implPath.find_last_of(L"\\/");
    std::size_t nameStart = (slash == std::wstring::npos) ? 0 : slash + 1;
    std::size_t nameLen = implPath.size() - nameStart;

    // 必须以 .dll 收尾，文件名 = stem + ".dll"
    if (nameLen <= 4 || !EqualsNoCase(implPath, implPath.size() - 4, 4, L".dll"))
        return implPath;
    std::size_t stemLen = nameLen - 4;

    // 可选 _dev 变体后缀（在架构段之后）
    std::size_t devLen = EqualsNoCase(implPath, nameStart + stemLen - 4, 4, L"_dev") ? 4 : 0;
    if (stemLen < devLen) return implPath;
    std::size_t baseLen = stemLen - devLen;

    static const wchar_t* const kArch[] = {L"_arm64", L"_x64"};
    static const wchar_t kBase[] = L"wind_tsf";
    const std::size_t kBaseLen = 8;
    for (const wchar_t* arch : kArch)
    {
        std::size_t archLen = 0;
        while (arch[archLen] != L'\0') ++archLen;
        if (baseLen != kBaseLen + archLen) continue;
        if (!EqualsNoCase(implPath, nameStart, kBaseLen, kBase)) continue;
        if (!EqualsNoCase(implPath, nameStart + kBaseLen, archLen, arch)) continue;

        // 去掉架构段，保留原有大小写的 _dev 与扩展名
        std::wstring out = implPath.substr(0, nameStart + kBaseLen);
        out += implPath.substr(nameStart + baseLen);
        return out;
    }
    return implPath;
}

} // namespace forwarder
} // namespace wind
