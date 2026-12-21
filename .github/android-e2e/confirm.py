import re
import sys
import xml.etree.ElementTree as ET

labels = sys.argv[2:] or ["install", "update"]
for node in ET.parse(sys.argv[1]).iter("node"):
    if ("packageinstaller" in node.get("package", "")
            and node.get("enabled") == "true"
            and node.get("text", "").lower() in labels):
        x, y, right, bottom = map(int, re.findall(r"\d+", node.get("bounds")))
        print((x + right) // 2, (y + bottom) // 2)
        break
else:
    sys.exit(1)
