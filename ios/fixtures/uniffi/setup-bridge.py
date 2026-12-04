from pathlib import Path
import shutil
import sys


sources = Path(sys.argv[1]) / "src"
fixtures = Path(__file__).resolve().parent
bindings = fixtures.parents[2] / "crates/cate-mobile/bindings"
modules = ["bridge", "workspace_bridge", "panel_bridge", "swift_direct"]
for name in modules:
    shutil.copyfile(bindings / (name + ".rs"), sources / (name + ".rs"))
if sys.argv[2:] == []:
    shutil.copyfile(fixtures / "scripted_workspace.rs", sources / "scripted_workspace.rs")
    modules.append("scripted_workspace")
elif sys.argv[2:] != ["--app"]:
    raise SystemExit("expected --app or no additional options")

library = sources / "lib.rs"
library.write_text(
    library.read_text()
    + "\n" + "".join(f"mod {name};\n" for name in modules)
    + "\nuniffi::setup_scaffolding!();\n"
)

navigation = sources / "navigation.rs"
original = navigation.read_text()
declaration = "pub struct MobileWorkspaceOpen {"
if original.count(declaration) != 1:
    raise SystemExit("MobileWorkspaceOpen declaration changed")
navigation.write_text(original.replace(declaration, "#[derive(Clone)]\n" + declaration))
