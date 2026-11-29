"""What an RDNA2 card computes for the float arithmetic family, under a MODE value.

The exact IEEE-754 model of ieee_float.py, given MODE's rounding directions
and denormal controls, plus the departures from IEEE-754 that native runs
found. Each rule is a finding, and the tests check that the recorded results
need exactly these rules. MODE[9:0], as the instructions here read it:

| Bits | Field |
| --- | --- |
| 1:0 | f32 rounding: nearest even, toward +inf, toward -inf, toward zero |
| 3:2 | f16 rounding |
| 4, 5 | f32 denormal sources kept, f32 denormal results kept; bit 5 also turns OMOD off |
| 6, 7 | f16 denormal sources kept, f16 denormal results kept |
| 8 | DX10 clamp: CLAMP turns a NaN into +0. Nothing else reads it |
| 9 | IEEE: NaN results quieted, min and max of a signaling NaN give it quieted, and OMOD off |

rdna2() is the plain instruction; form() adds the VOP3 modifiers of
check_float_forms.py, with rules of their own in FORM_RULES.
"""
from fractions import Fraction
import math
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ieee_float as ieee  # noqa: E402
from ieee_float import F16, F32, Env  # noqa: E402

RULES = {
    "flush": "Denormals of a width MODE flushes read as zeros of their sign, and a result that is "
             "tiny after rounding becomes a zero of its sign",
    "nan-kept": "With MODE.IEEE clear, a NaN source comes back as it is, signaling NaNs unquieted, "
                "except through an f16 conversion",
    "invalid-negative": "An invalid operation gives the negative quiet NaN, 0xffc00000 or 0xfe00",
    "invalid-first": "0 * inf in a multiply-add is invalid even when the addend is a NaN",
    "sub-negates": "v_sub_f32 negates its second source and adds, so a NaN there changes sign",
}
LEGACY = {"v_mul_legacy_f32": "v_mul_f32", "v_fmac_legacy_f32": "v_fmac_f32", "v_fma_legacy_f32": "v_fma_f32"}
FUSED = ("v_fmac_f32", "v_fma_f32", "v_fma_mix_f32", "v_fma_mixlo_f16", "v_pk_fmac_f16")
ARITY = {**dict.fromkeys(FUSED, 3),
         **dict.fromkeys(("v_mul_f32", "v_add_f32", "v_sub_f32", "v_min_f32", "v_max_f32"), 2)}


def envs(mode, flush=True):
    """The f32 and f16 environments MODE gives; without `flush`, denormals are kept."""
    keep = (True,) * 4 if not flush else tuple(bool(mode >> bit & 1) for bit in (4, 5, 6, 7))
    return Env(F32, mode & 3, *keep[:2]), Env(F16, mode >> 2 & 3, *keep[2:])


def zero_times_infinity(x, y, fmt, keep_in):
    if not keep_in:
        x, y = ieee.flushed(x, fmt), ieee.flushed(y, fmt)
    sign, infinity, _ = ieee.fields(fmt)
    x, y = x & ~sign, y & ~sign
    return (x == 0 and y == infinity) or (x == infinity and y == 0)


def nan_result(out, sources, fmt, result, keep_in, fused, quieting, rules):
    """The result as the card writes it where the model gives a NaN or the
    operation is invalid. `sources` are in `fmt`, the result in `result`."""
    late = fused and "invalid-first" in rules and zero_times_infinity(*sources[:2], fmt, keep_in)
    if not late and not ieee.is_nan(out, result):
        return out
    nans = [x for x in sources if ieee.is_nan(x, fmt)]
    if nans and not late:
        # A conversion to f16 quiets the NaN, as the model does.
        return nans[0] if "nan-kept" in rules and not quieting and result == fmt else out
    return ieee.default_nan(result) | (ieee.fields(result)[0] if "invalid-negative" in rules else 0)


def extreme(name, a, b, env32, quieting, rules):
    """min and max ignore a NaN, except that with MODE.IEEE set a signaling NaN wins, quieted."""
    if quieting:
        signaling = [x for x in (a, b) if ieee.is_nan(x) and not x & 0x00400000]
        if signaling:
            return ieee.quiet(signaling[0])
    if ieee.is_nan(a) and ieee.is_nan(b) and "nan-kept" in rules:
        return a
    return ieee.model(name, a, b, 0, env32)


def rdna2(name, s0, s1, s2, mode, rules=tuple(RULES)):
    """The result word: sources as float.hip gives them, under MODE `mode`."""
    env32, env16 = envs(mode, "flush" in rules)
    quieting = bool(mode >> 9 & 1)
    if name in ("v_min_f32", "v_max_f32"):
        return extreme(name, s0, s1, env32, quieting, rules)
    if name == "v_sub_f32" and "sub-negates" in rules:
        name, s1 = "v_add_f32", s1 ^ 0x80000000
    if name in LEGACY:
        # The DX9 forms: a zero times anything, infinity and NaN included, is +0.
        # The multiply-adds flush every denormal whatever MODE says.
        if name != "v_mul_legacy_f32" and "flush" in rules:
            env32 = env32._replace(keep_in=False, keep_out=False)
        zero = [x for x in (s0, s1) if (x if env32.keep_in else ieee.flushed(x)) & 0x7fffffff == 0]
        if zero and name == "v_mul_legacy_f32":
            return 0
        if zero:
            s0, s1 = 0, 0x3f800000
        name = LEGACY[name]
    out = ieee.model(name, s0, s1, s2, env32, env16)
    if name.startswith("v_cvt_"):
        return out
    fused = name in FUSED
    if name == "v_pk_fmac_f16":
        low, high = (nan_result(out >> shift & 0xffff, [v >> shift & 0xffff for v in (s0, s1, s2)], F16, F16,
                                env16.keep_in, fused, quieting, rules) for shift in (0, 16))
        return low | high << 16
    # The mix source is an f16 widened to f32, so the f16 flush applies to it first.
    half = s0 & 0xffff if env16.keep_in else ieee.flushed(s0 & 0xffff, F16)
    sources = [ieee.widen(half), s1, s2] if name == "v_fma_mix_f32" else [s0, s1, s2][:ARITY.get(name, 1)]
    result = F16 if name == "v_fma_mixlo_f16" else F32
    return nan_result(out, sources, F32, result, env32.keep_in, fused, quieting, rules)


# ----- VOP3 result and source modifiers (check_float_forms.py) -----

MODIFIERS = {"clamp", "mul2", "mul4", "div2", "neg1", "neg2", "neg3", "abs1", "abs2", "abs3"}
FORM_RULES = {
    "omod-off": "OMOD does nothing when MODE.IEEE or f32 denormal results (MODE bit 5) are set",
    "omod-zero": "OMOD makes a zero or denormal result +0",
    "clamp-nan": "CLAMP turns a NaN into +0 when MODE.DX10_CLAMP is set, and passes it otherwise",
    "clamp-zero": "CLAMP makes -0 +0",
}
ONE32, ONE16 = 0x3f800000, 0x3c00


def modifiers(label):
    """(instruction, abs mask, neg mask, OMOD scale, CLAMP) of a check_float_forms.py label:
    the instruction, then its modifiers joined by underscores."""
    parts = label.split("_")
    mods = []
    while parts[-1] in MODIFIERS:
        mods.insert(0, parts.pop())
    absolute = sum(int(m[3]) for m in mods if m.startswith("abs"))
    negate = sum(int(m[3]) for m in mods if m.startswith("neg"))
    scale = {"mul2": 2, "mul4": 4, "div2": Fraction(1, 2)}
    omod = next((scale[m] for m in mods if m in scale), 1)
    return "_".join(parts), absolute, negate, omod, "clamp" in mods


def fraction(a, mode):
    """v_fract_f32: S0 - floor(S0), rounded as MODE says; a result of 1.0 becomes the float below it.
    NaNs follow the nan-kept and invalid-negative rules."""
    env32 = envs(mode)[0]
    if not env32.keep_in:
        a = ieee.flushed(a)
    if ieee.is_nan(a):
        return ieee.quiet(a) if mode >> 9 & 1 else a
    negative, magnitude = ieee.decode(a)
    if magnitude is None:
        return ieee.default_nan() | 0x80000000
    value = -magnitude if negative else magnitude
    out = ieee.encode(False, value - math.floor(value), env32)
    return 0x3f7fffff if out == ONE32 else out


def scaled(out, omod, mode, rules=tuple(FORM_RULES)):
    """OMOD on an f32 result: the rounded result scaled exactly, then rounded and flushed as MODE says."""
    if omod == 1 or ("omod-off" in rules and mode & 0x220) or ieee.is_nan(out):
        return out
    negative, magnitude = ieee.decode(out)
    if magnitude is None:
        return out
    if magnitude == 0 or ieee.is_denormal(out):
        return 0 if "omod-zero" in rules else out
    return ieee.encode(negative, magnitude * omod, envs(mode)[0])


def clamped(out, mode, fmt=F32, rules=tuple(FORM_RULES)):
    """CLAMP to [0, 1]."""
    if ieee.is_nan(out, fmt):
        return 0 if "clamp-nan" in rules and mode & 0x100 else out
    negative, magnitude = ieee.decode(out, fmt)
    if negative:
        return 0 if magnitude or "clamp-zero" in rules else out
    return (ONE32 if fmt == F32 else ONE16) if magnitude is None or magnitude >= 1 else out


def form(label, s0, s1, s2, mode, rules=tuple(FORM_RULES), base=rdna2):
    """The result word of a check_float_forms.py form: sources as float_forms.hip gives them.
    Source modifiers (abs, then neg) apply before `base`, the unmodified instruction, and
    OMOD then CLAMP to its result. `base` can be a cached rdna2()."""
    name, absolute, negate, omod, clamp = modifiers(label)
    s0, s1 = ((x & 0x7fffffff if absolute >> j & 1 else x) ^ (0x80000000 if negate >> j & 1 else 0)
              for j, x in enumerate((s0, s1)))
    if name in ("v_fma_mixlo_f16", "v_fma_mixhi_f16"):
        # Both halves are computed alike; CLAMP applies to the f16 result.
        out = base("v_fma_mixlo_f16", s0, s1, s2, mode)
        out = clamped(out, mode, F16, rules) if clamp else out
        return out << 16 if name == "v_fma_mixhi_f16" else out
    if name == "v_fract_f32":
        out = fraction(s0, mode)
    elif name.startswith("v_cvt_f32_ubyte"):
        out = ieee.encode(False, Fraction(s0 >> 8 * int(name[-1]) & 0xff))
    else:
        out = base(name, s0, s1, s2, mode)
    out = scaled(out, omod, mode, rules)
    return clamped(out, mode, F32, rules) if clamp else out
