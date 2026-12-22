"""A small SPIR-V disassembler: enough names to read what DXVK hands a
driver. Unknown opcodes print by number. Usage: python3 -I spvdis.py x.spv
"""
import struct
import sys

OPS = {
    3: "Source", 5: "Name", 6: "MemberName", 7: "String", 10: "Extension",
    11: "ExtInstImport", 12: "ExtInst", 14: "MemoryModel", 15: "EntryPoint",
    16: "ExecutionMode", 17: "Capability", 19: "TypeVoid", 20: "TypeBool",
    21: "TypeInt", 22: "TypeFloat", 23: "TypeVector", 24: "TypeMatrix",
    25: "TypeImage", 26: "TypeSampler", 27: "TypeSampledImage", 28: "TypeArray",
    29: "TypeRuntimeArray", 30: "TypeStruct", 32: "TypePointer", 33: "TypeFunction",
    41: "ConstantTrue", 42: "ConstantFalse", 43: "Constant", 44: "ConstantComposite",
    46: "ConstantNull", 54: "Function", 55: "FunctionParameter", 56: "FunctionEnd",
    57: "FunctionCall", 59: "Variable", 61: "Load", 62: "Store", 65: "AccessChain",
    66: "InBoundsAccessChain", 71: "Decorate", 72: "MemberDecorate",
    79: "VectorShuffle", 80: "CompositeConstruct", 81: "CompositeExtract",
    82: "CompositeInsert", 86: "SampledImage", 87: "ImageSampleImplicitLod",
    88: "ImageSampleExplicitLod", 95: "ImageFetch", 100: "Image",
    109: "ConvertFToU", 110: "ConvertFToS", 111: "ConvertSToF", 112: "ConvertUToF",
    113: "UConvert", 114: "SConvert", 115: "FConvert", 124: "Bitcast",
    126: "SNegate", 127: "FNegate", 128: "IAdd", 129: "FAdd", 130: "ISub",
    131: "FSub", 132: "IMul", 133: "FMul", 134: "UDiv", 135: "SDiv", 136: "FDiv",
    137: "UMod", 138: "SRem", 139: "SMod", 141: "FMod", 142: "VectorTimesScalar",
    148: "Dot", 164: "LogicalEqual", 165: "LogicalNotEqual", 166: "LogicalOr",
    167: "LogicalAnd", 168: "LogicalNot", 169: "Select", 170: "IEqual",
    171: "INotEqual", 172: "UGreaterThan", 173: "SGreaterThan",
    174: "UGreaterThanEqual", 175: "SGreaterThanEqual", 176: "ULessThan",
    177: "SLessThan", 178: "ULessThanEqual", 179: "SLessThanEqual",
    180: "FOrdEqual", 182: "FOrdNotEqual", 184: "FOrdLessThan",
    186: "FOrdGreaterThan", 188: "FOrdLessThanEqual", 190: "FOrdGreaterThanEqual",
    194: "ShiftRightLogical", 195: "ShiftRightArithmetic", 196: "ShiftLeftLogical",
    197: "BitwiseOr", 198: "BitwiseXor", 199: "BitwiseAnd", 200: "Not",
    201: "BitFieldInsert", 202: "BitFieldSExtract", 203: "BitFieldUExtract",
    245: "Phi", 246: "LoopMerge", 247: "SelectionMerge", 248: "Label",
    249: "Branch", 250: "BranchConditional", 251: "Switch", 252: "Kill",
    253: "Return", 254: "ReturnValue", 255: "Unreachable", 5380: "DemoteToHelperInvocation",
}
GLSL = {
    1: "Round", 4: "FAbs", 8: "Floor", 9: "Ceil", 10: "Fract", 13: "Sin", 14: "Cos",
    26: "Pow", 27: "Exp", 28: "Log", 29: "Exp2", 30: "Log2", 31: "Sqrt",
    32: "InverseSqrt", 37: "FMin", 38: "UMin", 39: "SMin", 40: "FMax", 41: "UMax",
    42: "SMax", 43: "FClamp", 46: "FMix", 50: "Fma", 66: "Length", 68: "Cross",
    69: "Normalize", 79: "NMin", 80: "NMax", 81: "NClamp",
}
STORAGE = {0: "UniformConstant", 1: "Input", 2: "Uniform", 3: "Output", 6: "Private",
           7: "Function", 9: "PushConstant", 12: "StorageBuffer"}


def text(words):
    raw = b"".join(w.to_bytes(4, "little") for w in words)
    return raw.split(b"\0")[0].decode(errors="replace")


def main(path):
    data = open(path, "rb").read()
    w = struct.unpack("<%dI" % (len(data) // 4), data)
    print("; version %x, bound %d" % (w[1], w[3]))
    i = 5
    names = {}
    while i < len(w):
        n, op = w[i] >> 16, w[i] & 0xFFFF
        a = list(w[i + 1:i + n])
        i += n
        name = OPS.get(op, "op%d" % op)
        if op in (5,):
            names[a[0]] = text(a[1:])
            print("Name %%%d %s" % (a[0], names[a[0]]))
            continue
        if op in (6, 7, 10, 11):
            print(name, a[:2] if op == 6 else "", text(a[2:] if op == 6 else a[1:] if op == 11 else a))
            continue
        if op == 12:
            print("%%%d = ExtInst %s %s" % (a[1], GLSL.get(a[3], a[3]), ["%%%d" % x for x in a[4:]]))
            continue
        if op == 59:
            print("%%%d = Variable ptr %%%d %s" % (a[1], a[0], STORAGE.get(a[2], a[2])))
            continue
        print(name, " ".join(str(x) if x > 0xFFFF or op in (43, 71, 72, 16, 17, 25, 21, 22) else "%%%d" % x for x in a))


if __name__ == "__main__":
    main(sys.argv[1])
