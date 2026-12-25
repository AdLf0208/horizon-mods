"""Synthetic images only. No network or game files needed."""
import contextlib
import importlib.util
import io
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

from PIL import Image

spec = importlib.util.spec_from_file_location("texture_review", Path(__file__).with_name("texture_review.py"))
review = importlib.util.module_from_spec(spec)
spec.loader.exec_module(review)


def archive(name, image):
    data = io.BytesIO()
    image.save(data, format="PNG")
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as z:
        z.writestr(name, data.getvalue())
    return out.getvalue()


class Textures(unittest.TestCase):
    def setUp(self):
        self.image = Image.new("RGBA", (16, 16))
        shades = [(i * i + i // 16) % 8 for i in range(256)]
        self.image.putdata([(x * 25, x * 10, 255, 255) for x in shades])
        self.jar = archive("assets/minecraft/textures/block/test.png", self.image)
        self.ref = review.Reference(io.BytesIO(self.jar))

    def test_exact_after_png_decode(self):
        self.assertEqual(self.ref.match(self.image), ("exact", "block/test.png"))

    def test_small_sprite_needs_five_visible_pixels_for_an_exact_match(self):
        image = Image.new("RGBA", (4, 4))
        for n in range(6):
            if n:
                image.putpixel(((n - 1) % 4, (n - 1) // 4), (n, 0, 0, 255))
            ref = review.Reference(io.BytesIO(archive("assets/minecraft/textures/small.png", image)))
            self.assertEqual(ref.match(image), ("exact", "small.png") if n == 5 else None)

    def test_high_colour_partition_needs_four_repeated_shades(self):
        for repeated in (0, 3, 4):
            image = Image.new("RGBA", (8, 8))
            image.putdata([(i % (64 - repeated), 0, 0, 255) for i in range(64)])
            ref = review.Reference(io.BytesIO(archive("assets/minecraft/textures/detail.png", image)))
            recoloured = image.point(lambda x: (x * 3) % 256)
            expected = ("palette or crop", "detail.png") if repeated == 4 else None
            self.assertEqual(ref.match(recoloured), expected)

    def test_recoloured_scaled_and_padded(self):
        other = self.image.point(lambda x: (x * 3) % 256)
        padded = Image.new("RGBA", (40, 40))
        padded.paste(other.resize((32, 32), Image.Resampling.NEAREST), (1, 3))
        self.assertEqual(self.ref.match(padded), ("palette or crop", "block/test.png"))

    def test_overdraw(self):
        other = self.image.copy()
        other.paste("red", (0, 0, 16, 3))
        self.assertEqual(self.ref.match(other), ("partial", "block/test.png"))

    def test_edited_recolour_with_transparency(self):
        image = self.image.copy()
        image.paste((0, 0, 0, 0), (0, 0, 16, 2))
        ref = review.Reference(io.BytesIO(archive("assets/minecraft/textures/paper.png", image)))
        other = image.point(lambda x: x // 2)
        other.paste((10, 20, 30, 128), (3, 5, 12, 6))
        self.assertEqual(ref.match(other)[1], "paper.png")

    def test_coincidences(self):
        self.assertIsNone(self.ref.match(self.image.transpose(Image.Transpose.ROTATE_90)))
        for image in (self.image.resize((2, 2)), Image.new("RGBA", (16, 16), "red")):
            ref = review.Reference(io.BytesIO(archive("assets/minecraft/textures/test.png", image)))
            self.assertIsNone(ref.match(image))

    def test_new_mod_packages_only_and_advisory_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("head", "base"):
                (root / name / "mods").mkdir(parents=True)
            for kind, char in (("native-mod", "a"), ("mod", "b"), ("resourcepack", "c"), ("mod", "d")):
                sha = char * 64
                entry = f'kind = "{kind}"\n[[versions]]\nsha256 = "{sha}"\n'
                (root / "head/mods" / f"{char}.toml").write_text(entry)
                if char == "d":
                    (root / "base/mods/d.toml").write_text(entry)
                if char in "ab":
                    (root / sha).write_bytes(archive(f"assets/{char}/test.png", self.image))
            with mock.patch.object(review, "client", return_value=io.BytesIO(self.jar)), \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                self.assertEqual(review.main([root / "base", root / "head", root]), 42)
            self.assertIn("2 possible", out.getvalue())
            self.assertIn("Wait for a reviewer", out.getvalue())


if __name__ == "__main__":
    unittest.main()
