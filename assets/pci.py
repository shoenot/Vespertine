#!/usr/bin/env python3
import urllib.request
from pathlib import Path

PCI_IDS_URL = "https://ucw.cz"
LOCAL_PATHS = [Path("/usr/share/hwdata/pci.ids"), Path("/usr/share/misc/pci.ids")]

def load_pci_ids() -> str:
    for path in LOCAL_PATHS:
        if path.exists():
            return path.read_text(encoding="utf-8", errors="replace")
    with urllib.request.urlopen(PCI_IDS_URL) as resp:
        return resp.read().decode("utf-8", errors="replace")

def escape_rust(s: str) -> str:
    return s.replace("\\", "\\\\").replace('"', '\\"')

def generate():
    text = load_pci_ids()
    classes = {}  # class_id -> (name, {sub_id -> (sub_name, {prog_id -> prog_name})})
    cur_class = None
    cur_sub = None
    in_classes = False

    for line in text.splitlines():
        if not line or line.startswith("#"):
            continue
        if line.startswith("C "):
            in_classes = True
            parts = line[2:].split("  ", 1)
            cur_class = int(parts[0].strip(), 16)
            classes[cur_class] = (parts[1].strip(), {})
            cur_sub = None
        elif in_classes:
            if not line.startswith("\t"):
                break
            if line.startswith("\t\t") and cur_class is not None and cur_sub is not None:
                parts = line[2:].split("  ", 1)
                prog_id = int(parts[0].strip(), 16)
                classes[cur_class][1][cur_sub][1][prog_id] = parts[1].strip()
            elif line.startswith("\t") and cur_class is not None:
                parts = line[1:].split("  ", 1)
                cur_sub = int(parts[0].strip(), 16)
                classes[cur_class][1][cur_sub] = (parts[1].strip(), {})

    out = [
        "// Auto-generated from pci.ids — do not edit manually.",
        "#![allow(clippy::match_same_arms)]",
        "",
        "pub fn pci_class_name(class: u8, subclass: u8, prog_if: u8) -> &'static str {",
        "    match (class, subclass, prog_if) {",
    ]

    for c_id, (c_name, subs) in sorted(classes.items()):
        for s_id, (s_name, progs) in sorted(subs.items()):
            for p_id, p_name in sorted(progs.items()):
                label = escape_rust(f"{s_name} ({p_name})")
                out.append(f'        (0x{c_id:02x}, 0x{s_id:02x}, 0x{p_id:02x}) => "{label}",')
            out.append(f'        (0x{c_id:02x}, 0x{s_id:02x}, _) => "{escape_rust(s_name)}",')
        out.append(f'        (0x{c_id:02x}, _, _) => "{escape_rust(c_name)}",')

    out.extend([
        '        _ => "Unknown device",',
        "    }",
        "}",
        "",
    ])

    Path("pci_classes.rs").write_text("\n".join(out), encoding="utf-8")
    print(f"Wrote pci_classes.rs ({len(classes)} base classes)")

if __name__ == "__main__":
    generate()
