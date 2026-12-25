"""Windows shell icon and version metadata for the GUI and its installer."""
from pathlib import Path
import struct
import sys

root = Path(__file__).resolve().parents[1]
out = root / 'target/desktop-stage'
logo = (root / 'desktop/ui/assets/peek.png').read_bytes()
width,height = struct.unpack_from('>II',logo,16)
icon = struct.pack('<HHHBBBBHHII',0,1,1,width,height,0,0,1,32,len(logo),22)+logo
(out/'locker.ico').write_bytes(icon)
version = sys.argv[1]
numbers = version.replace('.',',')+',0'
(out/'locker.rc').write_text(f"""1 ICON "target/desktop-stage/locker.ico"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004L
FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "ProductName", "Locker Desktop"
            VALUE "CompanyName", "Locker"
            VALUE "FileDescription", "Locker Desktop"
            VALUE "FileVersion", "{version}"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
""",encoding='ascii')
