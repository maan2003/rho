"""`render_typst`: the bundled Typst, run for real. The dev shell names it
in RHO_TYPST, as the build bakes it into `_rho.typst()`."""

import io
import json
import os
import re
import struct
import tempfile
import unittest
from contextlib import redirect_stdout
from unittest import mock

from . import fake_rho  # noqa: F401  (installs the fake `_rho`)

from rho import tools, workset

#: The visuals skill, whose examples must render.
SKILL = os.path.join(
    os.path.dirname(__file__), *[".."] * 5, ".agents", "skills", "visuals", "SKILL.md"
)


def png_size(path):
    with open(path, "rb") as file:
        head = file.read(24)
    assert head[:8] == b"\x89PNG\r\n\x1a\n", path
    return struct.unpack(">II", head[16:24])


def blocks(markdown, lang):
    """The bodies of the fenced blocks in `lang`, fenced with three
    backticks or more."""
    return re.findall(r"(?ms)^(`{3,})" + lang + r"\n(.*?)^\1$", markdown)


@unittest.skipUnless(os.environ.get("RHO_TYPST"), "no bundled Typst (RHO_TYPST)")
class RenderTypst(unittest.TestCase):
    def setUp(self):
        self.workset = tempfile.TemporaryDirectory()
        self.addCleanup(self.workset.cleanup)
        self.root = os.path.realpath(self.workset.name)
        # No Typst cache or data of the user's: packages come from the bundle.
        self.home = os.path.join(self.root, "home")
        os.mkdir(self.home)
        self.state = os.path.join(self.root, "state")
        for patch in (
            mock.patch.object(workset, "root", self.root),
            mock.patch.object(workset, "state", self.state),
            mock.patch.dict(
                os.environ,
                {"HOME": self.home, "XDG_CACHE_HOME": self.home, "XDG_DATA_HOME": self.home},
            ),
        ):
            patch.start()
            self.addCleanup(patch.stop)
        here = os.getcwd()
        os.chdir(self.root)
        self.addCleanup(os.chdir, here)

    def render(self, source, **kwargs):
        with redirect_stdout(io.StringIO()) as out:
            path = tools.render_typst(source, **kwargs)
        return str(path), out.getvalue()

    def test_a_diagram_is_a_png_as_wide_as_the_column_at_2x(self):
        source = (
            "#diagram(\n"
            '  node((0, 0), part("Agent", "sends"), name: <a>),\n'
            '  node((1, 0), part("Log", "keeps"), name: <b>),\n'
            '  edge(<a>, <b>, "-|>"),\n'
            ")\n"
        )
        path, printed = self.render(source)
        # In rho's state for the workset, not among the workset's files.
        self.assertEqual(os.path.dirname(path), os.path.join(self.state, "renders"))
        self.assertEqual(printed.strip(), path)
        width, height = png_size(path)
        # 390 pt at 192 ppi: the 520 px column, twice over.
        self.assertEqual(width, 1040)
        self.assertTrue(40 < height < 400, height)
        # The same drawing is the same file; another is another.
        self.assertEqual(self.render(source)[0], path)
        self.assertNotEqual(self.render(source + "More words.\n")[0], path)

    def test_an_error_names_the_line_of_the_source_not_of_the_prelude(self):
        with self.assertRaises(RuntimeError) as raised:
            self.render("Words.\n\n#let x = 1 +\n")
        text = str(raised.exception)
        self.assertIn("source:3:", text)
        self.assertRegex(text, r"(?m)^\s*3 │ #let x = 1 \+$")
        self.assertNotIn("<stdin>", text)

    def test_the_source_reads_data_under_its_root_and_nothing_outside_it(self):
        repo = os.path.join(self.root, "repo")
        os.mkdir(repo)
        with open(os.path.join(repo, "frames.json"), "w") as file:
            json.dump({"ms": [3, 5, 8]}, file)
        os.chdir(repo)
        # Relative to the notebook's directory, or to the root named.
        self.render('#let d = json("frames.json")\n#d.ms.sum()\n')
        self.render('#let d = json("repo/frames.json")\n#d.ms.sum()\n', root=self.root)
        with self.assertRaises(RuntimeError) as raised:
            self.render('#read("../home/x")\n')
        self.assertIn("escape the project root", str(raised.exception))
        with self.assertRaises(ValueError):
            self.render("x", root=os.path.dirname(self.root))

    def test_packages_come_from_the_bundle_and_nothing_is_downloaded(self):
        self.render('#import "@preview/cetz:0.5.2"\n#import "@preview/timeliney:0.4.0"\nx\n')
        self.assertEqual(os.listdir(self.home), [])
        with self.assertRaises(RuntimeError) as raised:
            self.render('#import "@preview/tablex:0.0.9": tablex\n')
        text = str(raised.exception)
        # The download went to the proxy no one listens on, not the network.
        self.assertIn("Connection refused", text)
        self.assertIn("@preview/fletcher:0.5.8", text)

    def test_every_example_in_the_visuals_skill_renders_without_a_warning(self):
        with open(SKILL, encoding="utf-8") as file:
            skill = file.read()
        examples = [body for _, body in blocks(skill, "typst")]
        self.assertGreaterEqual(len(examples), 4)
        # The data an example reads: a `json` block after the line naming its file.
        for name, content in re.findall(r"`([\w.-]+\.json)`:\n\n```json\n(.*?)```", skill, re.S):
            with open(os.path.join(self.root, name), "w") as file:
                file.write(content)
        for example in examples:
            with self.subTest(example=example.splitlines()[0]):
                path, printed = self.render(example)
                self.assertEqual(printed.strip(), path, "a warning")
                self.assertEqual(png_size(path)[0], 1040)
