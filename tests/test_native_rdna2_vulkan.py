"""The recorded RDNA 2 float results against the exact IEEE-754 model and the ALU check's models.

The receipt is evidence/native-rdna2-vulkan-float.json, written on an RDNA 2
card by tools/native_rdna2/vulkan_float.py, so no GPU is needed here. Where
the card departs from IEEE-754, the departure is a finding: RULES describes
it, the card must follow IEEE-754 plus exactly those rules, and each rule
must account for the number of results EXPECTED records. Run
`python -m tests.test_native_rdna2_vulkan --table` to print the counts by
instruction with an example of each.
"""
from collections import Counter
import json
from pathlib import Path
import sys
import unittest

from tools.native_rdna2 import ieee_float as ieee
from tools.native_rdna2.vulkan_float import MODES, TABLE
from tools.check_basic_alu_gpu import PACKED, matches, mix_f32, mix_to_half, results

ROOT = Path(__file__).resolve().parents[1]
EVIDENCE = ROOT / "evidence/native-rdna2-vulkan-float.json"

# Which widths lose their denormals in each mode, as (f32, f16). RADV keeps f16
# denormals unless told otherwise, and flushes f32 ones unless told to keep them.
FLUSHES = {"default": (True, False), "denorm-preserve": (False, False), "denorm-flush": (True, True),
           "rte": (True, False), "signed-zero-inf-nan": (True, False)}
# What the card does where IEEE-754 leaves a choice open or where the card departs from it.
RULES = {
    "flush": "Denormals of a width the mode flushes read as zeros of their sign, and a result that is "
             "tiny after rounding becomes a zero of its sign",
    "nan-kept": "A NaN source comes back as it is, signaling NaNs unquieted, except through an f16 conversion",
    "invalid-negative": "An invalid operation gives the negative quiet NaN, 0xffc00000 or 0xfe00",
    "invalid-first": "0 * inf in a multiply-add is invalid even when the addend is a NaN",
    "sub-negates": "v_sub_f32 negates its second source and adds, so a NaN there changes sign",
}
FUSED = ("v_fmac_f32", "v_fma_f32", "v_fma_mix_f32", "v_fma_mixlo_f16", "v_pk_fmac_f16")
ARITY = {**dict.fromkeys(FUSED, 3),
         **dict.fromkeys(("v_mul_f32", "v_add_f32", "v_sub_f32", "v_min_f32", "v_max_f32"), 2)}

# Results each rule is needed for, by mode, on the recorded inputs. The rte
# and signed-zero-inf-nan modes gave the default mode's bits for every instruction.
EXPECTED = {
    "default": {"flush": 592, "invalid-first": 43, "invalid-negative": 131, "nan-kept": 1329, "sub-negates": 97},
    "denorm-preserve": {"invalid-first": 7, "invalid-negative": 77, "nan-kept": 1341, "sub-negates": 97},
    "denorm-flush": {"flush": 905, "invalid-first": 56, "invalid-negative": 191, "nan-kept": 1323, "sub-negates": 97},
}
# Results check_basic_alu_gpu.py's models reject, by mode. The flush rule explains each.
ALU_CHECK_REJECTS = {"default": 250, "denorm-flush": 552, "rte": 250, "signed-zero-inf-nan": 250}


def lanes(receipt, name):
    """(inputs, {mode: output words}) of each lane of one instruction."""
    entry = receipt["instructions"][name]
    inputs = [tuple(int(w, 16) for w in line.split()) for line in receipt["inputs"][entry["inputs"]]]
    width, modes = entry["words_per_lane"], {}
    for mode, record in entry["modes"].items():
        words = [int(w, 16) for line in entry["modes"][record.get("same_outputs_as", mode)]["outputs"]
                 for w in line.split()]
        modes[mode] = [words[i * width:(i + 1) * width] for i in range(len(inputs))]
    return [(lane, {mode: out[i] for mode, out in modes.items()}) for i, lane in enumerate(inputs)]


def zero_times_infinity(x, y, fmt, flush):
    if flush:
        x, y = ieee.flushed(x, fmt), ieee.flushed(y, fmt)
    sign, infinity, _ = ieee.fields(fmt)
    x, y = x & ~sign, y & ~sign
    return (x == 0 and y == infinity) or (x == infinity and y == 0)


def nan_result(out, sources, fmt, result, flush, fused, rules):
    """The result as the card writes it where the model gives a NaN or the
    operation is invalid. `sources` are in `fmt`, the result in `result`."""
    late = fused and "invalid-first" in rules and zero_times_infinity(*sources[:2], fmt, flush)
    if not late and not ieee.is_nan(out, result):
        return out
    nans = [x for x in sources if ieee.is_nan(x, fmt)]
    if nans and not late:
        # A conversion to f16 quiets the NaN, as the model does.
        return nans[0] if "nan-kept" in rules and result == fmt else out
    return ieee.default_nan(result) | (ieee.fields(result)[0] if "invalid-negative" in rules else 0)


def card(name, mode, lane, rules=tuple(RULES)):
    """The card's output words, as IEEE-754 and the chosen RULES give them."""
    a, b, c = lane
    flush32, flush16 = FLUSHES[mode] if "flush" in rules else (False, False)
    if name == "v_sub_f32" and "sub-negates" in rules:
        name, b = "v_add_f32", b ^ 0x80000000
    out = ieee.model(name, a, b, c, flush32, flush16)
    if name.startswith("v_cvt_"):
        return out
    fused = name in FUSED
    if name == "v_pk_fmac_f16":
        low, high = (nan_result(out[0] >> shift & 0xffff, [v >> shift & 0xffff for v in lane], ieee.F16, ieee.F16,
                                flush16, fused, rules) for shift in (0, 16))
        return [low | high << 16]
    # The mix source is an f16 widened to f32, so the f16 flush applies to it first.
    half = ieee.flushed(a & 0xffff, ieee.F16) if flush16 else a & 0xffff
    sources = [ieee.widen(half), b, c] if name == "v_fma_mix_f32" else [a, b, c][:ARITY.get(name, 1)]
    result = ieee.F16 if name == "v_fma_mixlo_f16" else ieee.F32
    out[0] = nan_result(out[0], sources, ieee.F32, result, flush32, fused, rules)
    return out


def responsible(name, mode, lane, got):
    """The rules without which the card's result would not be predicted."""
    if card(name, mode, lane, ()) == got:
        return ()
    return tuple(rule for rule in RULES if card(name, mode, lane, tuple(r for r in RULES if r != rule)) != got)


def disagreements(receipt):
    """{(instruction, mode, rules): [count, example]} of every result IEEE-754 alone does not give."""
    found = {}
    for name in receipt["instructions"]:
        for lane, outputs in lanes(receipt, name):
            for mode, got in outputs.items():
                rules = responsible(name, mode, lane, got)
                if rules:
                    entry = found.setdefault((name, mode, rules), [0, (lane, got, ieee.model(name, *lane))])
                    entry[0] += 1
    return found


def repo_model(name, lane):
    """check_basic_alu_gpu.py's expectation of the first output word."""
    if name == "v_fma_mix_f32":
        return mix_f32("lff")(*lane)
    if name == "v_fma_mixlo_f16":
        return mix_to_half("fff")(*lane)
    if name == "v_pk_fmac_f16":
        return PACKED["v_pk_fma_f16"][1](*lane)
    return results(name, list(lane))[0]


def rejections(receipt):
    """(instruction, mode, lane, card's words) that the ALU check's models reject."""
    return [(name, mode, lane, got) for name in TABLE for lane, outputs in lanes(receipt, name)
            for mode, got in outputs.items() if not matches(got[0], repo_model(name, lane))]


class NativeRdna2VulkanTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.receipt = json.loads(EVIDENCE.read_text(encoding="utf-8"))

    def test_receipt_holds_every_instruction_and_mode_from_an_rdna2_card(self):
        self.assertTrue(self.receipt["device"]["rdna2"])
        self.assertEqual(set(self.receipt["instructions"]), set(TABLE))
        for name, entry in self.receipt["instructions"].items():
            self.assertEqual(set(entry["modes"]), set(MODES), name)
            for mode in entry["modes"].values():
                self.assertIn(name, mode["float_instructions"])
            for mode in ("rte", "signed-zero-inf-nan"):
                self.assertEqual(entry["modes"][mode].get("same_outputs_as"), "default", (name, mode))

    def test_card_follows_ieee_754_and_the_documented_rules(self):
        wrong = [(name, mode, [f"{x:08x}" for x in lane], [f"{x:08x}" for x in got])
                 for name in TABLE for lane, outputs in lanes(self.receipt, name) for mode, got in outputs.items()
                 if card(name, mode, lane) != got]
        self.assertEqual(wrong[:10], [], f"{len(wrong)} results no rule explains")

    def test_each_rule_accounts_for_the_recorded_results(self):
        counts = {}
        for (name, mode, rules), (count, _) in disagreements(self.receipt).items():
            for rule in rules:
                counts.setdefault(mode, Counter())[rule] += count
        self.assertEqual({mode: dict(c) for mode, c in counts.items() if mode in EXPECTED}, EXPECTED)

    def test_alu_check_models_reject_only_flushed_denormals(self):
        rejected = rejections(self.receipt)
        self.assertEqual(dict(Counter(mode for _, mode, _, _ in rejected)), ALU_CHECK_REJECTS)
        unexplained = [(name, mode, lane) for name, mode, lane, got in rejected
                       if "flush" not in responsible(name, mode, lane, got)]
        self.assertEqual(unexplained, [])

    def test_rules_by_hand(self):
        self.assertEqual(card("v_fmac_f32", "default", (0x00800000, 0x3f000000, 0)), [0])
        self.assertEqual(card("v_fmac_f32", "denorm-preserve", (0x00800000, 0x3f000000, 0)), [0x00400000])
        # 2^-126 - 2^-150 rounds to the smallest normal, but is exact with an unbounded exponent.
        self.assertEqual(card("v_mul_f32", "default", (0x00800000, 0x3f7fffff, 0)), [0])
        self.assertEqual(card("v_mul_f32", "denorm-preserve", (0x00800000, 0x3f7fffff, 0)), [0x00800000])
        # (1 - 2^-46) * 2^-126 rounds to the smallest normal with an unbounded exponent too.
        self.assertEqual(card("v_mul_f32", "default", (0x00800001, 0x3f7ffffe, 0)), [0x00800000])
        self.assertEqual(card("v_add_f32", "default", (0x7f800001, 0x3f800000, 0)), [0x7f800001])
        self.assertEqual(card("v_mul_f32", "default", (0x7f800000, 0, 0)), [0xffc00000])
        self.assertEqual(card("v_fma_f32", "default", (0x7f800000, 0, 0x7fc00000)), [0xffc00000, 0x7fc00000])
        self.assertEqual(card("v_sub_f32", "default", (0, 0x7fc00000, 0)), [0xffc00000])  # the NaN negated
        self.assertEqual(card("v_min_f32", "default", (0x7f800001, 0x3f800000, 0)), [0x3f800000])
        self.assertEqual(card("v_min_f32", "denorm-preserve", (0x80000000, 0, 0)), [0x80000000])
        self.assertEqual(card("v_max_f32", "denorm-preserve", (0x80000000, 0, 0)), [0])
        self.assertEqual(card("v_fma_mixlo_f16", "default", (0x7f800001, 0x3f800000, 0)), [0x7e00])


def table():
    """Results IEEE-754 alone does not give, by instruction and rule, in the
    default and denorm-preserve modes, and an example of each kind."""
    receipt = json.loads(EVIDENCE.read_text(encoding="utf-8"))
    counts, examples = {}, {}
    for (name, mode, rules), (count, (lane, got, model)) in sorted(disagreements(receipt).items()):
        for rule in rules:
            counts.setdefault(name, Counter())[mode, rule] += count
        sources = " ".join(f"{x:08x}" for x in lane[:ARITY.get(name, 1)])
        examples.setdefault(rules, f"`{name}` {sources}: card {got[0]:08x}, IEEE-754 {model[0]:08x}")
    print("| Instruction | " + " | ".join(RULES) + " |")
    print("| --- |" + " ---: |" * len(RULES))
    for name in TABLE:
        cells = [" / ".join(str(counts.get(name, {}).get((mode, rule), 0)) for mode in ("default", "denorm-preserve"))
                 for rule in RULES]
        print(f"| `{name}` | " + " | ".join(cells) + " |")
    print()
    for rules, example in examples.items():
        print(f"- {' + '.join(rules)}: {example}")
    print("\nALU check models reject:", dict(Counter((n, m) for n, m, _, _ in rejections(receipt))))


if __name__ == "__main__":
    if "--table" in sys.argv:
        table()
    else:
        unittest.main()
