"""parts.py <gi folder> <helio folder> [part ...]: switches parts of GI off in the shaders on disk, for a
measurement. Without a part it puts the shaders back (git checkout of the two files' folders). Never commit this."""
import subprocess, sys

GI, HELIO, PARTS = sys.argv[1], sys.argv[2], sys.argv[3:]
S = GI + "/feature/shaders/"
F = HELIO + "/crates/helio-frame-api/src/shaders/"
E = {
    # The first bounce alone: hits reflect only their own direct light.
    "one": [
        (S + "gi_hit.wgsl", "gi_hit_probes(at, n), false", "vec3<f32>(0.0), false"),
        (S + "gi_hit.wgsl", "GiHitCell(c.direct / PI, c.indirect / PI,", "GiHitCell(c.direct / PI, vec3<f32>(0.0),"),
        (S + "gi_hit.wgsl", "vec3<f32>(0.0), c.indirect / PI, false", "vec3<f32>(0.0), vec3<f32>(0.0), false"),
    ],
    # The first two bounces: the cache without its bounced part.
    "two": [(S + "gi_light.wgsl", "        bounced *= way;\n", "        bounced *= 0.0 * way;\n")],
    # No limit on bright rays, and the denoiser cuts none.
    "nolimit": [
        (S + "gi_guide.wgsl", "return select(1.0, most / brings, brings > most);", "return 1.0;"),
        (F + "denoise_irradiance.wgsl", "const DENOISE_OUTLIER: f32 = 4.0 *", "const DENOISE_OUTLIER: f32 = 4.0e8 *"),
    ],
    # No rays towards lamps.
    "nolamps": [
        (S + "gi_gather.wgsl", "} else if lamp && rays_in[i].t_max > 0.0 && gather_answer.x != 0u {",
         "} else if false && lamp && rays_in[i].t_max > 0.0 && gather_answer.x != 0u {"),
        (S + "gi_gather.wgsl", "light.lamp = lamp_density(leaf,", "light.lamp = 0.0 * lamp_density(leaf,"),
    ],
    # No aimed rays: all by the cosine.
    "noguide": [(S + "gi_guide.wgsl", "    return sum / (sum + 0.5);", "    return 0.0 * sum;")],
}
subprocess.run(["git", "-C", GI, "checkout", "-q", "--", "feature/shaders"], check=True)
subprocess.run(["git", "-C", HELIO, "checkout", "-q", "--", "crates/helio-frame-api/src/shaders"], check=True)
for part in PARTS:
    for path, a, b in E[part]:
        text = open(path, encoding="utf-8", newline="").read()
        crlf = "\r\n" in text
        text = text.replace("\r\n", "\n")
        assert text.count(a) == 1, (part, a, text.count(a))
        text = text.replace(a, b)
        open(path, "w", encoding="utf-8", newline="").write(text.replace("\n", "\r\n") if crlf else text)
print("parts:", " ".join(PARTS) or "none")
