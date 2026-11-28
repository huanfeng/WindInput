// ForwarderPath 判据测试（ARM64 包：实现 DLL 路径 → 转发器路径）
//
// 跑法（纯 C++17、不含 Win32 头）：
//   g++ -std=c++17 -Wall -Wextra -I../include -o forwarder_path_test forwarder_path_test.cpp && ./forwarder_path_test
//
// 变异检验：
//   - 不区分大小写改成区分 ⇒ 「大小写」红；
//   - 对整条路径而非文件名匹配 ⇒ 「带 _arm64 的目录名」红；
//   - 去掉 _dev 处理 ⇒ dev 两条红；
//   - 放宽到任意 *_x86 ⇒ 「x86 不动」红。

#include "ForwarderPath.h"

#include <cstdio>
#include <string>

namespace
{
using wind::forwarder::ResolveForwarderPath;
int g_failures = 0;

void Eq(const std::wstring& in, const std::wstring& want, const char* what)
{
    std::wstring got = ResolveForwarderPath(in);
    if (got != want)
    {
        std::printf("FAIL: %s\n", what);
        ++g_failures;
    }
}
} // namespace

int main()
{
    Eq(L"C:\\Windows\\System32\\IME\\WindInput\\wind_tsf_arm64.dll",
       L"C:\\Windows\\System32\\IME\\WindInput\\wind_tsf.dll", "arm64 实现 → 转发器");
    Eq(L"C:\\x\\wind_tsf_x64.dll", L"C:\\x\\wind_tsf.dll", "x64 实现 → 转发器");
    Eq(L"C:\\x\\wind_tsf_arm64_dev.dll", L"C:\\x\\wind_tsf_dev.dll", "dev 变体 arm64");
    Eq(L"C:\\x\\wind_tsf_x64_dev.dll", L"C:\\x\\wind_tsf_dev.dll", "dev 变体 x64");
    Eq(L"C:\\x\\WIND_TSF_ARM64_DEV.DLL", L"C:\\x\\WIND_TSF_DEV.DLL", "大小写不敏感且保留原大小写");
    Eq(L"wind_tsf_arm64.dll", L"wind_tsf.dll", "无目录的裸文件名");
    Eq(L"C:/x/wind_tsf_arm64.dll", L"C:/x/wind_tsf.dll", "正斜杠分隔");

    Eq(L"C:\\x\\wind_tsf.dll", L"C:\\x\\wind_tsf.dll", "现有 x64 名不变");
    Eq(L"C:\\x\\wind_tsf_dev.dll", L"C:\\x\\wind_tsf_dev.dll", "现有 x64 dev 名不变");
    Eq(L"C:\\x\\wind_tsf_x86.dll", L"C:\\x\\wind_tsf_x86.dll", "x86 不动");
    Eq(L"C:\\x\\wind_tsf_x86_dev.dll", L"C:\\x\\wind_tsf_x86_dev.dll", "x86 dev 不动");

    Eq(L"C:\\a_arm64\\wind_tsf.dll", L"C:\\a_arm64\\wind_tsf.dll", "目录含 _arm64 不动");
    Eq(L"C:\\wind_tsf_arm64\\wind_tsf_arm64.dll", L"C:\\wind_tsf_arm64\\wind_tsf.dll", "目录同名只改文件名");
    Eq(L"C:\\a.b.c\\wind_tsf_x64.dll", L"C:\\a.b.c\\wind_tsf.dll", "带点目录名");

    Eq(L"C:\\x\\other_arm64.dll", L"C:\\x\\other_arm64.dll", "非本产品文件名不动");
    Eq(L"C:\\x\\wind_tsf_arm64_extra.dll", L"C:\\x\\wind_tsf_arm64_extra.dll", "多余后缀不动");
    Eq(L"C:\\x\\wind_tsf_arm64.dll.bak", L"C:\\x\\wind_tsf_arm64.dll.bak", "非 .dll 结尾不动");
    Eq(L"C:\\x\\wind_tsf_arm64", L"C:\\x\\wind_tsf_arm64", "无扩展名不动");
    Eq(L"C:\\x\\xwind_tsf_arm64.dll", L"C:\\x\\xwind_tsf_arm64.dll", "前缀多字符不动");
    Eq(L"", L"", "空串");
    Eq(L".dll", L".dll", "只有扩展名");
    Eq(L"_dev.dll", L"_dev.dll", "只有 _dev 不越界");

    if (g_failures == 0) std::printf("all passed\n");
    return g_failures == 0 ? 0 : 1;
}
