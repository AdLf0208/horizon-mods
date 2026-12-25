"""Advisory comparison with Minecraft 26.4.1. Keep the client and all reference data in memory."""
import hashlib
import io
import re
import sys
import tomllib
import urllib.request
import zipfile
from collections import defaultdict
from pathlib import Path

import numpy as np
from PIL import Image

CLIENT = "c51ee711a01fe08367403248f57ab6be85b372ac"
PREFIX = "assets/minecraft/textures/"


def client():
    url = f"https://piston-data.mojang.com/v1/objects/{CLIENT}/client.jar"
    with urllib.request.urlopen(url, timeout=60) as response:
        data = response.read(42629498)
    if len(data) != 42629497 or hashlib.sha1(data).hexdigest() != CLIENT:
        raise ValueError("unexpected client download")
    return io.BytesIO(data)


def images(archive, prefix=""):
    with zipfile.ZipFile(archive) as z:
        for info in z.infolist():
            if not (info.filename.startswith(prefix) and info.filename.lower().endswith(".png")):
                continue
            if info.file_size > 16 << 20:
                raise ValueError("oversized PNG")
            with z.open(info) as src, Image.open(src, formats=["PNG"]) as image:
                if image.width * image.height > 4096**2:
                    raise ValueError("oversized image")
                yield info.filename[len(prefix):], image.convert("RGBA")


def variants(image):
    # Also compare through transparent margins and integer nearest-neighbour scaling.
    box = image.getbbox()
    if not box:
        return
    yield image
    if box != (0, 0, *image.size):
        image = image.crop(box)
        yield image
    for scale in (2, 3, 4, 8):
        if image.width % scale or image.height % scale:
            continue
        small = image.resize((image.width // scale, image.height // scale), Image.Resampling.NEAREST)
        if small.resize(image.size, Image.Resampling.NEAREST).tobytes() == image.tobytes():
            yield small


def visible_detail(image):
    """Count visible pixels, ignoring blank fills and single-colour silhouettes."""
    rgba = np.asarray(image).reshape(-1, 4)
    visible = rgba[rgba[:, 3] != 0].view(np.uint32).ravel()
    return len(visible) if len(visible) and not np.all(visible == visible[0]) else 0


def pattern(image):
    # Number each distinct colour in first-seen order, independent of the palette.
    pixels = np.asarray(image).view(np.uint32).ravel()
    mask = np.asarray(image)[:, :, 3].ravel() != 0
    visible = pixels[mask]
    _, first, inverse = np.unique(visible, return_index=True, return_inverse=True)
    order = first.argsort().argsort()
    # All-unique gradients would otherwise match every other gradient.
    # Detailed textures can also have many unique shades among repeated ones.
    if len(first) < 2 or (len(first) > len(visible) // 2 and np.count_nonzero(np.bincount(inverse) >= 2) < 4):
        return None
    return image.size, np.packbits(mask).tobytes(), order[inverse].tobytes()


class Reference:
    def __init__(self, archive):
        self.exact = {}
        self.patterns = {}
        groups = defaultdict(list)
        for name, image in images(archive, PREFIX):
            visible = visible_detail(image)
            if visible >= 5:
                self.exact[image.size, hashlib.sha256(image.tobytes()).digest()] = name
            if visible < 16 or image.width * image.height < 32:
                continue
            for variant in variants(image):
                if variant.width * variant.height <= 65536:
                    shape = pattern(variant)
                    if shape:
                        self.patterns.setdefault(shape, name)
            if image.width * image.height <= 4096:
                groups[image.size].append((name, np.asarray(image)))
        self.groups = {}
        for size, entries in groups.items():
            names, images_ = zip(*entries)
            rgba = np.stack(images_).reshape(len(names), -1, 4)
            self.groups[size] = names, rgba.view(np.uint32)[:, :, 0], rgba[:, :, 3] != 0, brightness(rgba)

    def match(self, image):
        exact = self.exact.get((image.size, hashlib.sha256(image.tobytes()).digest()))
        if exact:
            return "exact", exact
        if image.width * image.height < 32 or visible_detail(image) < 16:
            return
        for variant in variants(image):
            if variant.width * variant.height > 65536:
                continue
            shape = pattern(variant)
            if shape in self.patterns:
                return "palette or crop", self.patterns[shape]
        if image.size not in self.groups:
            return
        # Overpainting can change the mask and split palette entries. Compare
        # visible pixels only, charging additions and deletions against overlap.
        names, pixels, masks, light = self.groups[image.size]
        rgba = np.asarray(image).reshape(-1, 4)
        mask = rgba[:, 3] != 0
        union = (masks | mask).sum(axis=1)
        shared = masks & mask
        same = ((pixels == rgba.view(np.uint32).ravel()) & shared).sum(axis=1) / union
        best = same.argmax()
        if same[best] >= .75:
            return "partial", names[best]
        # Correlation catches lightness-preserving tints even with many colours.
        # Plain borders and square panels often correlate with unrelated
        # blocks. Demand detail on both sides for approximate recolours.
        target = rgba.view(np.uint32).ravel()
        if mask.all() or not detailed(target[mask]):
            return
        close = np.flatnonzero(shared.sum(axis=1) >= .95 * union)
        if not len(close):
            return
        corr = light[close] @ brightness(rgba[None, ...])[0]
        closest = close[corr.argmax()]
        if corr.max() >= .96 and detailed(pixels[closest, masks[closest]]):
            return "tint", names[closest]
        # For edited pixel art, count the most common replacement for each
        # source colour. Require repeated shades and a nontrivial target.
        best, found = .85, None
        for rank in np.argsort(corr)[-5:]:
            i = close[rank]
            if corr[rank] < .75 or not detailed(pixels[i, masks[i]]):
                continue
            both = shared[i]
            colours, x = np.unique(pixels[i, both], return_inverse=True)
            if len(colours) > both.sum() / 4:
                continue
            y = np.unique(target[both], return_inverse=True)[1]
            pairs, counts = np.unique(x * len(y) + y, return_counts=True)
            matches = np.zeros(len(colours), dtype=int)
            np.maximum.at(matches, pairs // len(y), counts)
            score = matches.sum() / union[i]
            if score > best:
                best, found = score, names[i]
        if found:
            return "edited palette", found


def detailed(pixels):
    _, counts = np.unique(pixels, return_counts=True)
    return len(counts) >= 4 and counts.max() <= .65 * len(pixels)


def brightness(rgba):
    visible = rgba[:, :, 3] != 0
    light = rgba[:, :, :3].mean(axis=2) * visible
    light -= visible * (light.sum(axis=1) / visible.sum(axis=1).clip(min=1))[:, None]
    return light / np.linalg.norm(light, axis=1).clip(min=1)[:, None]


def packages(root):
    for path in (root / "mods").glob("*.toml"):
        entry = tomllib.loads(path.read_text())
        if entry["kind"] in ("mod", "native-mod"):
            for version in entry["versions"]:
                yield version["sha256"]


def scan(reference, package):
    for path, image in images(package):
        hit = reference.match(image)
        if hit:
            yield path, *hit


def main(args):
    if len(args) == 1:
        files = [Path(args[0])]
    else:
        base, head, directory = map(Path, args)
        files = [directory / sha for sha in sorted(set(packages(head)) - set(packages(base)))
                 if re.fullmatch("[0-9a-f]{64}", sha)]
    if not files:
        return 0
    reference = Reference(client())
    count = 0
    for path in files:
        for name, reason, source in scan(reference, path):
            count += 1
            if count <= 100:
                safe = re.sub(r"[^a-zA-Z0-9_./+-]", "?", name)[:256]
                print(f"{safe} ({reason}) ~ {source}")
    if count:
        print(f"{count} possible Minecraft texture matches. Wait for a reviewer. Simple shapes can coincide.")
        return 42
    print("No matching Minecraft textures found.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
