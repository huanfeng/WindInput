// manifest 的 uiAccess 由环境变量 UIA_SPIKE_UIACCESS（true/false，默认 true）决定，
// 同一份源码编出 A/B/C（true）与 D（false）变体。
fn main() {
    println!("cargo:rerun-if-env-changed=UIA_SPIKE_UIACCESS");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ui = std::env::var("UIA_SPIKE_UIACCESS").unwrap_or_else(|_| "true".into());
    let manifest = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0" xmlns:asmv3="urn:schemas-microsoft-com:asm.v3">
  <assemblyIdentity type="win32" name="com.windinput.uiaprobe" version="1.0.0.0"/>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="{ui}"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <asmv3:application>
    <asmv3:windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
    </asmv3:windowsSettings>
  </asmv3:application>
</assembly>
"#
    );
    let mut res = winresource::WindowsResource::new();
    res.set_manifest(&manifest);
    res.set("FileDescription", "UIAccess band spike probe");
    res.set("ProductName", "WindInput spike");
    if let Err(e) = res.compile() {
        println!("cargo:warning=资源嵌入失败: {e}");
    }
}
