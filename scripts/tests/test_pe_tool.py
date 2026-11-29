"""pe_tool.py 单测：用合成的最小 PE 覆盖架构判定、ARM64X、签名前后指纹。
运行：python3 -m unittest discover -s scripts/tests -p 'test_*.py'
"""
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import pe_tool  # noqa: E402


def make_pe(machine=0x8664, sections=(".text",), pe32plus=True, cert=None, checksum=0, pad_to=0x400):
    """合成最小 PE。cert=bytes 时模拟 signtool：校验和改写 + 8 对齐追加证书 + 填 Security 目录项。"""
    pe_off = 0x80
    opt_size = 240 if pe32plus else 224
    n = len(sections)
    hdr = bytearray(max(pad_to, pe_off + 24 + opt_size + n * 40))
    hdr[:2] = b"MZ"
    struct.pack_into("<I", hdr, 0x3C, pe_off)
    hdr[pe_off : pe_off + 4] = b"PE\0\0"
    struct.pack_into("<HH", hdr, pe_off + 4, machine, n)
    struct.pack_into("<H", hdr, pe_off + 20, opt_size)
    opt = pe_off + 24
    struct.pack_into("<H", hdr, opt, 0x20B if pe32plus else 0x10B)
    struct.pack_into("<I", hdr, opt + 64, checksum)
    dd = opt + (112 if pe32plus else 96)
    struct.pack_into("<I", hdr, dd - 4, 16)
    for i, name in enumerate(sections):
        hdr[opt + opt_size + i * 40 : opt + opt_size + i * 40 + len(name)] = name.encode()
    # 一段「代码」，内容随便，签名前后必须不变
    body = bytes(range(256)) * 4
    data = bytes(hdr) + body
    if cert is not None:
        data = bytearray(data)
        struct.pack_into("<I", data, opt + 64, 0xDEADBEEF)  # 签名改了校验和
        while len(data) % 8:
            data.append(0)
        off = len(data)
        struct.pack_into("<II", data, dd + 4 * 8, off, len(cert))
        data += cert
        data = bytes(data)
    return data


class PeToolTest(unittest.TestCase):
    def test_kinds(self):
        self.assertEqual(pe_tool.parse_pe(make_pe(0x8664))["kind"], "x64")
        self.assertEqual(pe_tool.parse_pe(make_pe(0x14C, pe32plus=False))["kind"], "x86")
        self.assertEqual(pe_tool.parse_pe(make_pe(0xAA64))["kind"], "arm64")
        self.assertEqual(pe_tool.parse_pe(make_pe(0xAA64, (".text", ".a64xrm")))["kind"], "arm64x")
        # x64 机器类型带 .a64xrm 不算 ARM64X
        self.assertEqual(pe_tool.parse_pe(make_pe(0x8664, (".a64xrm",)))["kind"], "x64")

    def test_not_pe(self):
        with self.assertRaises(pe_tool.PeError):
            pe_tool.parse_pe(b"hello world" * 10)

    def test_expected_kind(self):
        e = pe_tool.expected_kind
        self.assertEqual(e("wind_tsf.dll"), "arm64x")
        self.assertEqual(e("wind_tsf_dev.dll"), "arm64x")
        self.assertEqual(e("wind_tsf_arm64.dll"), "arm64")
        self.assertEqual(e("wind_tsf_arm64_dev.dll"), "arm64")
        self.assertEqual(e("wind_tsf_x64.dll"), "x64")
        self.assertEqual(e("wind_tsf_x86_dev.dll"), "x86")
        self.assertEqual(e("wind_input.exe"), "arm64")

    def _pkg(self, forwarder_sections=(".text", ".a64xrm"), signed=False, x64_machine=0x8664):
        d = Path(tempfile.mkdtemp())
        c = b"CERT" * 10 if signed else None
        (d / "wind_tsf.dll").write_bytes(make_pe(0xAA64, forwarder_sections, cert=c))
        (d / "wind_tsf_arm64.dll").write_bytes(make_pe(0xAA64, cert=c))
        (d / "wind_tsf_x64.dll").write_bytes(make_pe(x64_machine, cert=c))
        (d / "wind_tsf_x86.dll").write_bytes(make_pe(0x14C, pe32plus=False, cert=c))
        (d / "wind_input.exe").write_bytes(make_pe(0xAA64, cert=c))
        (d / "readme.txt").write_text("x")
        return d

    def test_check_package_ok(self):
        self.assertEqual(pe_tool.check_package(self._pkg(), False), [])

    def test_check_package_forwarder_not_arm64x(self):
        probs = pe_tool.check_package(self._pkg(forwarder_sections=(".text",)), False)
        self.assertEqual(len(probs), 1)
        self.assertIn("wind_tsf.dll", probs[0])

    def test_check_package_wrong_arch_exe(self):
        d = self._pkg()
        (d / "wind_input.exe").write_bytes(make_pe(0x8664))
        self.assertTrue(any("wind_input.exe" in p for p in pe_tool.check_package(d, False)))

    def test_require_signed(self):
        self.assertEqual(len(pe_tool.check_package(self._pkg(), True)), 5)
        self.assertEqual(pe_tool.check_package(self._pkg(signed=True), True), [])

    def test_sign_roundtrip_ok(self):
        d = self._pkg()
        snap = pe_tool.snapshot(d)
        for p in pe_tool.root_pes(d):  # 模拟 signtool：只改校验和 / 目录项 / 追加证书
            kind = pe_tool.parse_pe(p.read_bytes())
            raw = p.read_bytes()
            machine = struct.unpack_from("<H", raw, 0x80 + 4)[0]
            secs = tuple(kind["sections"])
            p.write_bytes(make_pe(machine, secs, pe32plus=(machine != 0x14C), cert=b"SIG" * 100))
        self.assertEqual(pe_tool.verify_signed(d, snap), [])

    def test_sign_corrupts_arm64x(self):
        d = self._pkg()
        snap = pe_tool.snapshot(d)
        for p in pe_tool.root_pes(d):
            raw = p.read_bytes()
            machine = struct.unpack_from("<H", raw, 0x80 + 4)[0]
            kind = pe_tool.parse_pe(raw)
            secs = tuple(kind["sections"])
            if p.name == "wind_tsf.dll":
                secs = (".text",)  # 签名流程把 .a64xrm 弄丢了
            p.write_bytes(make_pe(machine, secs, pe32plus=(machine != 0x14C), cert=b"SIG" * 100))
        probs = pe_tool.verify_signed(d, snap)
        self.assertTrue(any("wind_tsf.dll" in p and "arm64x" in p for p in probs))

    def test_sign_touches_body(self):
        d = self._pkg()
        snap = pe_tool.snapshot(d)
        p = d / "wind_input.exe"
        raw = bytearray(make_pe(0xAA64, cert=b"SIG" * 100))
        raw[0x500] ^= 0xFF  # 正文被改
        p.write_bytes(bytes(raw))
        for q in pe_tool.root_pes(d):
            if q.name != "wind_input.exe":
                q.write_bytes(make_pe(struct.unpack_from("<H", q.read_bytes(), 0x84)[0], tuple(pe_tool.parse_pe(q.read_bytes())["sections"]),
                                      pe32plus=(q.name != "wind_tsf_x86.dll"), cert=b"SIG" * 100))
        probs = pe_tool.verify_signed(d, snap)
        self.assertTrue(any("wind_input.exe" in s and "之外" in s for s in probs))

    def test_unsigned_after_sign_detected(self):
        d = self._pkg()
        snap = pe_tool.snapshot(d)  # 没签 → 证书为空
        self.assertTrue(any("没签上" in s for s in pe_tool.verify_signed(d, snap)))

    def test_allow_unsigned_skips_cert_check_only(self):
        d = self._pkg()
        snap = pe_tool.snapshot(d)
        self.assertEqual(pe_tool.verify_signed(d, snap, allow_unsigned=True), [])
        (d / "wind_tsf.dll").write_bytes(make_pe(0xAA64, (".text",)))  # 丢了 .a64xrm
        self.assertTrue(pe_tool.verify_signed(d, snap, allow_unsigned=True))

    def test_already_signed_resign_stable(self):
        """签名前已带证书（重签）时，指纹只取证书之前的部分。"""
        d = self._pkg(signed=True)
        snap = pe_tool.snapshot(d)
        self.assertEqual(pe_tool.verify_signed(d, snap), [])


if __name__ == "__main__":
    unittest.main()
