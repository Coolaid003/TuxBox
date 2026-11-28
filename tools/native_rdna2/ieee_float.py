"""An exact IEEE-754 model of the float instructions vulkan_float.py records.

Every result is computed exactly with fractions and rounded once, to nearest
with ties to even, keeping denormals. Where IEEE-754 leaves a choice open the
model makes this one, so every result is a single bit pattern:

- A NaN operand gives the first NaN operand, in source order, quieted
  (the quiet bit set, sign and payload kept). An f16 NaN widened to f32
  keeps its payload in the high bits of the significand.
- An invalid operation (0 * inf, inf - inf) gives the positive quiet NaN
  with no payload: 0x7fc00000, or 0x7e00 in f16.
- min and max are IEEE 754-2019 minimumNumber and maximumNumber: a NaN
  operand is ignored unless both are NaN, and -0 is below +0.
- Float to integer conversion, which IEEE-754 leaves unspecified outside the
  range, truncates and saturates, and gives 0 for NaN.

`flush32` and `flush16` model a float mode without denormals of that width,
which IEEE-754 does not have: denormal sources read as zeros of their sign,
and a result that is tiny after rounding (below the smallest normal once
rounded to the format's precision with an unbounded exponent) becomes a zero
of its sign.
"""
from fractions import Fraction
import math

F32, F16 = (8, 23), (5, 10)


def fields(fmt):
    exponent, mantissa = fmt
    return 1 << (exponent + mantissa), ((1 << exponent) - 1) << mantissa, (1 << mantissa) - 1


def is_nan(bits, fmt=F32):
    sign, exponent, mantissa = fields(fmt)
    return bits & exponent == exponent and bits & mantissa != 0


def is_denormal(bits, fmt=F32):
    sign, exponent, mantissa = fields(fmt)
    return bits & exponent == 0 and bits & mantissa != 0


def quiet(bits, fmt=F32):
    return bits | 1 << (fmt[1] - 1)


def default_nan(fmt=F32):
    return fields(fmt)[1] | 1 << (fmt[1] - 1)


def decode(bits, fmt=F32):
    """(negative, magnitude): an exact Fraction, or None for infinity."""
    sign, exponent, mantissa = fields(fmt)
    bias = (1 << (fmt[0] - 1)) - 1
    biased = (bits & exponent) >> fmt[1]
    negative = bool(bits & sign)
    if biased == exponent >> fmt[1]:
        return negative, None
    if biased == 0:
        return negative, Fraction(bits & mantissa, 1 << fmt[1]) * Fraction(2) ** (1 - bias)
    return negative, (1 + Fraction(bits & mantissa, 1 << fmt[1])) * Fraction(2) ** (biased - bias)


def flushed(bits, fmt=F32):
    return bits & fields(fmt)[0] if is_denormal(bits, fmt) else bits


def rounded(magnitude, bits, lowest=None):
    """(units, scale) with units * 2^(scale - bits) nearest the magnitude, ties
    to even, units below 2^bits, and 2^scale above it unless `lowest` holds it up."""
    scale = magnitude.numerator.bit_length() - magnitude.denominator.bit_length()
    while Fraction(2) ** scale <= magnitude:
        scale += 1
    while Fraction(2) ** (scale - 1) > magnitude:
        scale -= 1
    if lowest is not None:
        scale = max(scale, lowest)
    units = magnitude / Fraction(2) ** (scale - bits)
    whole, rest = units.numerator // units.denominator, units - units.numerator // units.denominator
    if rest > Fraction(1, 2) or (rest == Fraction(1, 2) and whole & 1):
        whole += 1
    if whole >> bits:
        whole, scale = whole >> 1, scale + 1
    return whole, scale


def encode(negative, magnitude, fmt=F32, flush=False):
    """The nearest value to an exact magnitude, ties to even; None is infinity."""
    sign, exponent, mantissa = fields(fmt)
    top = sign if negative else 0
    if magnitude is None:
        return top | exponent
    bias = (1 << (fmt[0] - 1)) - 1
    if magnitude == 0:
        return top
    if flush:
        # Tiny after rounding: rounded with an unbounded exponent, still below the smallest normal.
        whole, scale = rounded(magnitude, fmt[1] + 1)
        if whole * Fraction(2) ** (scale - fmt[1] - 1) < Fraction(2) ** (1 - bias):
            return top
    whole, scale = rounded(magnitude, fmt[1] + 1, 2 - bias)
    biased = scale - 1 + bias
    if biased >= exponent >> fmt[1]:
        return top | exponent
    if whole >> fmt[1] == 0:  # a denormal: the exponent field stays 0
        return top | whole
    return top | biased << fmt[1] | (whole & mantissa)


def widen(bits):
    """An f16 as the f32 holding it exactly; a NaN keeps its payload."""
    if is_nan(bits, F16):
        return (bits & 0x8000) << 16 | 0x7f800000 | (bits & 0x3ff) << 13
    negative, magnitude = decode(bits, F16)
    return encode(negative, magnitude)


def first_nan(operands, fmt):
    return next((quiet(x, fmt) for x in operands if is_nan(x, fmt)), None)


def fma(a, b, c, fmt=F32, flush=False):
    nan = first_nan((a, b, c), fmt)
    if nan is not None:
        return nan
    if flush:
        a, b, c = (flushed(x, fmt) for x in (a, b, c))
    (sa, ma), (sb, mb), (sc, mc) = (decode(x, fmt) for x in (a, b, c))
    sp = sa != sb
    if (ma is None and mb == 0) or (mb is None and ma == 0):
        return default_nan(fmt)
    if ma is None or mb is None:
        if mc is None and sc != sp:
            return default_nan(fmt)
        return encode(sp, None, fmt)
    if mc is None:
        return encode(sc, None, fmt)
    exact = (-1 if sp else 1) * ma * mb + (-1 if sc else 1) * mc
    if exact == 0:
        # An exact zero sum is +0, unless both terms are zeros of negative sign.
        return encode(sp and sc and ma * mb == 0 and mc == 0, Fraction(0), fmt)
    return encode(exact < 0, abs(exact), fmt, flush)


def mul(a, b, flush=False):
    return fma(a, b, 0x80000000, flush=flush)  # adding -0 keeps every product, zero signs included


def add(a, b, flush=False):
    return fma(a, 0x3f800000, b, flush=flush)


def sub(a, b, flush=False):
    return add(a, b, flush) if is_nan(b) else add(a, b ^ 0x80000000, flush)


def ordered(x):
    negative, magnitude = decode(x)
    value = math.inf if magnitude is None else magnitude
    return (-1 if negative else 1) * value, not negative


def extreme(a, b, pick):
    if is_nan(a) and is_nan(b):
        return quiet(a)
    if is_nan(a) or is_nan(b):
        return b if is_nan(a) else a
    return pick((a, b), key=ordered)


def integral(a, rule):
    if is_nan(a):
        return quiet(a)
    negative, magnitude = decode(a)
    if magnitude is None or magnitude == 0:
        return a
    value = rule((-1 if negative else 1) * magnitude)
    return encode(negative, Fraction(abs(value)))


def nearest_even(value):
    whole = math.floor(value)
    rest = value - whole
    return whole + (1 if rest > Fraction(1, 2) or (rest == Fraction(1, 2) and whole & 1) else 0)


def to_integer(a, low, high):
    if is_nan(a):
        return 0
    negative, magnitude = decode(a)
    value = (-math.inf if negative else math.inf) if magnitude is None else math.trunc((-1 if negative else 1) * magnitude)
    return int(max(low, min(high, value))) & 0xffffffff


def halves(word):
    return word & 0xffff, word >> 16


def model(name, a, b, c, flush32=False, flush16=False):
    """The output words of one lane, as vulkan_float.py's TABLE writes them."""
    if name == "v_fmac_f32":
        return [fma(a, b, c, flush=flush32)]
    if name == "v_fma_f32":
        return [fma(a, b, c, flush=flush32), c]
    if name == "v_fma_mix_f32":
        source = widen(flushed(a & 0xffff, F16) if flush16 else a & 0xffff)
        return [fma(source, b, c, flush=flush32)]
    if name == "v_fma_mixlo_f16":
        return [fma_to_half(a, b, c, flush32, flush16)]
    if name == "v_pk_fmac_f16":
        low, high = (fma(x, y, z, F16, flush16) for x, y, z in zip(halves(a), halves(b), halves(c)))
        return [low | high << 16]
    if flush32 and name != "v_cvt_f32_i32":
        a, b = flushed(a), flushed(b)
    unary = {"v_rndne_f32": lambda: integral(a, nearest_even), "v_trunc_f32": lambda: integral(a, math.trunc),
             "v_floor_f32": lambda: integral(a, math.floor), "v_ceil_f32": lambda: integral(a, math.ceil),
             "v_cvt_f32_i32": lambda: encode(a >> 31 == 1, Fraction(abs(a - (a >> 31 << 32)))),
             "v_cvt_i32_f32": lambda: to_integer(a, -2**31, 2**31 - 1),
             "v_cvt_u32_f32": lambda: to_integer(a, 0, 2**32 - 1),
             "v_mul_f32": lambda: mul(a, b, flush32), "v_add_f32": lambda: add(a, b, flush32),
             "v_sub_f32": lambda: sub(a, b, flush32),
             "v_min_f32": lambda: extreme(a, b, min), "v_max_f32": lambda: extreme(a, b, max)}
    return [unary[name]()]


def narrow(nan):
    """An f32 NaN as an f16 NaN, keeping the high bits of its payload."""
    return (nan >> 16 & 0x8000) | 0x7c00 | (nan >> 13 & 0x3ff)


def fma_to_half(a, b, c, flush32=False, flush16=False):
    """a * b + c over f32 sources, rounded once to f16; the high half is 0."""
    nan = first_nan((a, b, c), F32)
    if nan is not None:
        return narrow(nan)
    if flush32:
        a, b, c = (flushed(x) for x in (a, b, c))
    wide = fma(a, b, c)
    if is_nan(wide):
        return default_nan(F16)
    (sa, ma), (sb, mb), (sc, mc) = (decode(x) for x in (a, b, c))
    if wide & 0x7fffffff == 0x7f800000 and None in (ma, mb, mc):
        return encode(bool(wide >> 31), None, F16)
    exact = (-1 if sa != sb else 1) * ma * mb + (-1 if sc else 1) * mc
    if exact == 0:
        return (wide >> 16) & 0x8000
    return encode(exact < 0, abs(exact), F16, flush16)
