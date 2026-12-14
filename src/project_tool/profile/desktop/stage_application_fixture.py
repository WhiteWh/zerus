"""Prepare one private Windows image for a worktree application fixture."""
from pathlib import Path
import shutil
import sys


image = Path(sys.argv[1])
source = Path(sys._base_executable).resolve()
home = source.parent
shutil.copyfile(source, image)
for pattern in ("python*.dll", "vcruntime*.dll"):
    for library in home.glob(pattern):
        shutil.copyfile(library, image.with_name(library.name))
image.with_name("pyvenv.cfg").write_text(
    f"home = {home}\ninclude-system-site-packages = false\n", encoding="utf-8"
)
