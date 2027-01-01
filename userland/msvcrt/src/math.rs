//! The maths a program asks the C runtime for by name: the logarithms
//! and the exponential, the tangent and the inverse circular functions,
//! the hyperbolic ones, `_hypot`, `frexp`, `ldexp` and `ceil`.
//!
//! Each is worked out here from its own mathematics - a reduction of the
//! argument to a small interval, then a series on it - and the special
//! cases (what a NaN, an infinity, a zero or an argument outside the
//! domain gives, and what `errno` is left at) are the ones this machine's
//! Windows gave when its own C runtime was asked (msvcrt.dll, through a
//! console program with no window). `crttest` holds those answers.
//!
//! How close: the results are within one unit in the last place of the
//! true value over the ranges tried, and agree with Windows' to the same.
//! They are not promised to be the correctly rounded value in every case,
//! and Windows' are not either.
//!
//! The constants were computed with exact integer arithmetic (pi by
//! Machin's formula, the logarithms by the inverse hyperbolic tangent's
//! series) and rounded once, to the nearest double.

use super::failed;
use core::arch::x86_64::{_mm_cvtsd_f64, _mm_set_sd, _mm_setzero_pd, _mm_sqrt_sd};

const EDOM: i32 = 33;
const ERANGE: i32 = 34;

/// The NaN the processor itself makes for an invalid operation, which is
/// the one Windows' runtime hands back for an argument outside a
/// function's domain.
const INDEFINITE: f64 = f64::from_bits(0xFFF8_0000_0000_0000);

// pi/2, pi/4 and pi, each as a double and what the double left out.
const PIO2_HI: f64 = f64::from_bits(0x3ff921fb54442d18); // 1.5707963267948966
const PIO2_LO: f64 = f64::from_bits(0x3c91a62633145c07); // 6.123233995736766e-17
const PIO4_HI: f64 = f64::from_bits(0x3fe921fb54442d18); // 0.7853981633974483
const PIO4_LO: f64 = f64::from_bits(0x3c81a62633145c07); // 3.061616997868383e-17
const PI_LO: f64 = f64::from_bits(0x3ca1a62633145c07); // 1.2246467991473532e-16

// ln 2 in two pieces: a short one of thirty-two bits, so that a whole
// number of them up to the largest exponent is exact, and the rest.
const LN2_SHORT: f64 = f64::from_bits(0x3fe62e42fee00000);
const LN2_REST: f64 = f64::from_bits(0x3dea39ef35793c76);
const INV_LN2: f64 = f64::from_bits(0x3ff71547652b82fe);

// The same for log10(2), and 1/ln(10) as a double and what it left out.
const LOG10_2_SHORT: f64 = f64::from_bits(0x3fd3441350800000);
const LOG10_2_REST: f64 = f64::from_bits(0x3ddf79fef311f12b);
const INV_LN10_HI: f64 = f64::from_bits(0x3fdbcb7b1526e50e); // 0.4342944819032518
const INV_LN10_LO: f64 = f64::from_bits(0x3c695355baaafad3); // 1.098319650216765e-17

/// 2/pi's bits after the point, 1280 of them, most significant first:
/// enough to reduce the largest double by a quarter turn and still have
/// two hundred bits of the remainder.
const TWO_OVER_PI: [u64; 20] = [
    0xa2f9836e4e441529, 0xfc2757d1f534ddc0, 0xdb6295993c439041, 0xfe5163abdebbc561,
    0xb7246e3a424dd2e0, 0x06492eea09d1921c, 0xfe1deb1cb129a73e, 0xe88235f52ebb4484,
    0xe99c7026b45f7e41, 0x3991d639835339f4, 0x9c845f8bbdf9283b, 0x1ff897ffde05980f,
    0xef2f118b5a0a6d1f, 0x6d367ecf27cb09b7, 0x4f463f669e5fea2d, 0x7527bac7ebe5f17b,
    0x3d0739f78a5292ea, 0x6bfb5fb11f8d5d08, 0x56033046fc7b6bab, 0xf0cfbc209af4361d,
];

/// The arcsine's series: asin x = x + sum c[n] x^(2n+3), with
/// c[n] = (2m)! / (4^m (m!)^2 (2m+1)) for m = n + 1.
const ASIN: [f64; 30] = [
    f64::from_bits(0x3fc5555555555555), // 0.16666666666666666
    f64::from_bits(0x3fb3333333333333), // 0.075
    f64::from_bits(0x3fa6db6db6db6db7), // 0.044642857142857144
    f64::from_bits(0x3f9f1c71c71c71c7), // 0.030381944444444444
    f64::from_bits(0x3f96e8ba2e8ba2e9), // 0.022372159090909092
    f64::from_bits(0x3f91c4ec4ec4ec4f), // 0.017352764423076924
    f64::from_bits(0x3f8c99999999999a), // 0.01396484375
    f64::from_bits(0x3f87a87878787878), // 0.011551800896139705
    f64::from_bits(0x3f83fde50d79435e), // 0.009761609529194078
    f64::from_bits(0x3f812ef3cf3cf3cf), // 0.008390335809616815
    f64::from_bits(0x3f7df3bd37a6f4df), // 0.0073125258735988454
    f64::from_bits(0x3f7a6863d70a3d71), // 0.006447210311889649
    f64::from_bits(0x3f7782dda12f684c), // 0.005740037670841924
    f64::from_bits(0x3f751ba308d3dcb1), // 0.005153309682319905
    f64::from_bits(0x3f731683bdef7bdf), // 0.004660143486915096
    f64::from_bits(0x3f715ee9d45d1746), // 0.004240907093679363
    f64::from_bits(0x3f6fcaf8fb6db6db), // 0.003880964558837669
    f64::from_bits(0x3f6d3d2a8e0dd67d), // 0.0035692053938259347
    f64::from_bits(0x3f6b026f57b13b14), // 0.003297059503473485
    f64::from_bits(0x3f690cb77f60c7ce), // 0.0030578216492580306
    f64::from_bits(0x3f6750de64d7d05f), // 0.002846178401108942
    f64::from_bits(0x3f65c5f56efaaaab), // 0.00265787063820729
    f64::from_bits(0x3f6464c0950f7d47), // 0.0024894486782468836
    f64::from_bits(0x3f63275586c5f2f0), // 0.002338091892111975
    f64::from_bits(0x3f6208d3570ae5a6), // 0.0022014739737101384
    f64::from_bits(0x3f61052bc5fa960a), // 0.0020776610325181676
    f64::from_bits(0x3f6018f963c229bf), // 0.0019650336162772837
    f64::from_bits(0x3f5e82be60d9127e), // 0.0018622264064031275
    f64::from_bits(0x3f5cf7dea5b6e830), // 0.0017680811205154183
    f64::from_bits(0x3f5b8d2e5667ce6c), // 0.0016816093935831068
];

/// The doubles nearest ten to each power from -323 to 308. The logarithm
/// to base ten of one of these is the power itself once rounded, and
/// `log10` says so exactly rather than one place off.
const POWERS_OF_TEN: [u64; 632] = [
    0x0000000000000002, 0x0000000000000014, 0x00000000000000ca, 0x00000000000007e8,
    0x0000000000004f10, 0x00000000000316a2, 0x00000000001ee257, 0x000000000134d761,
    0x000000000c1069cd, 0x0000000078a42205, 0x00000004b6695433, 0x0000002f201d49fb,
    0x000001d74124e3d1, 0x000012688b70e62b, 0x0000b8157268fdaf, 0x000730d67819e8d2,
    0x0031fa182c40c60d, 0x0066789e3750f791, 0x009c16c5c5253575, 0x00d18e3b9b374169,
    0x0105f1ca820511c3, 0x013b6e3d22865634, 0x017124e63593f5e1, 0x01a56e1fc2f8f359,
    0x01dac9a7b3b7302f, 0x0210be08d0527e1d, 0x0244ed8b04671da5, 0x027a28edc580e50e,
    0x02b059949b708f29, 0x02e46ff9c24cb2f3, 0x03198bf832dfdfb0, 0x034feef63f97d79c,
    0x0383f559e7bee6c1, 0x03b8f2b061aea072, 0x03ef2f5c7a1a488e, 0x04237d99cc506d59,
    0x04585d003f6488af, 0x048e74404f3daadb, 0x04c308a831868ac9, 0x04f7cad23de82d7b,
    0x052dbd86cd6238d9, 0x05629674405d6388, 0x05973c115074bc6a, 0x05cd0b15a491eb84,
    0x060226ed86db3333, 0x0636b0a8e891ffff, 0x066c5cd322b67fff, 0x06a1ba03f5b21000,
    0x06d62884f31e93ff, 0x070bb2a62fe638ff, 0x07414fa7ddefe3a0, 0x0775a391d56bdc87,
    0x07ab0c764ac6d3a9, 0x07e0e7c9eebc444a, 0x081521bc6a6b555c, 0x084a6a2b85062ab3,
    0x0880825b3323dab0, 0x08b4a2f1ffecd15c, 0x08e9cbae7fe805b3, 0x09201f4d0ff10390,
    0x0954272053ed4474, 0x098930e868e89591, 0x09bf7d228322baf5, 0x09f3ae3591f5b4d9,
    0x0a2899c2f6732210, 0x0a5ec033b40fea93, 0x0a9338205089f29c, 0x0ac8062864ac6f43,
    0x0afe07b27dd78b14, 0x0b32c4cf8ea6b6ec, 0x0b677603725064a8, 0x0b9d53844ee47dd1,
    0x0bd25432b14ecea3, 0x0c06e93f5da2824c, 0x0c3ca38f350b22df, 0x0c71e6398126f5cb,
    0x0ca65fc7e170b33e, 0x0cdbf7b9d9cce00d, 0x0d117ad428200c08, 0x0d45d98932280f0a,
    0x0d7b4feb7eb212cd, 0x0db111f32f2f4bc0, 0x0de5566ffafb1eb0, 0x0e1aac0bf9b9e65c,
    0x0e50ab877c142ffa, 0x0e84d6695b193bf8, 0x0eba0c03b1df8af6, 0x0ef047824f2bb6da,
    0x0f245962e2f6a490, 0x0f596fbb9bb44db4, 0x0f8fcbaa82a16121, 0x0fc3df4a91a4dcb5,
    0x0ff8d71d360e13e2, 0x102f0ce4839198db, 0x1063680ed23aff89, 0x1098421286c9bf6b,
    0x10ce5297287c2f45, 0x1102f39e794d9d8b, 0x1137b08617a104ee, 0x116d9ca79d89462a,
    0x11a281e8c275cbda, 0x11d72262f3133ed1, 0x120ceafbafd80e85, 0x124212dd4de70913,
    0x12769794a160cb58, 0x12ac3d79c9b8fe2e, 0x12e1a66c1e139edd, 0x1316100725988694,
    0x134b9408eefea839, 0x13813c85955f2923, 0x13b58ba6fab6f36c, 0x13eaee90b964b047,
    0x1420d51a73deee2d, 0x14550a6110d6a9b8, 0x148a4cf9550c5426, 0x14c0701bd527b498,
    0x14f48c22ca71a1bd, 0x1529af2b7d0e0a2d, 0x15600d7b2e28c65c, 0x159410d9f9b2f7f3,
    0x15c91510781fb5f0, 0x15ff5a549627a36c, 0x16339874ddd8c623, 0x16687e92154ef7ac,
    0x169e9e369aa2b597, 0x16d322e220a5b17e, 0x1707eb9aa8cf1dde, 0x173de6815302e556,
    0x1772b010d3e1cf56, 0x17a75c1508da432b, 0x17dd331a4b10d3f6, 0x18123ff06eea847a,
    0x1846cfec8aa52598, 0x187c83e7ad4e6efe, 0x18b1d270cc51055f, 0x18e6470cff6546b6,
    0x191bd8d03f3e9864, 0x1951678227871f3e, 0x1985c162b168e70e, 0x19bb31bb5dc320d2,
    0x19f0ff151a99f483, 0x1a253eda614071a4, 0x1a5a8e90f9908e0d, 0x1a90991a9bfa58c8,
    0x1ac4bf6142f8eefa, 0x1af9ef3993b72ab8, 0x1b303583fc527ab3, 0x1b6442e4fb671960,
    0x1b99539e3a40dfb8, 0x1bcfa885c8d117a6, 0x1c03c9539d82aec8, 0x1c38bba884e35a7a,
    0x1c6eea92a61c3118, 0x1ca3529ba7d19eaf, 0x1cd8274291c6065b, 0x1d0e3113363787f2,
    0x1d42deac01e2b4f7, 0x1d779657025b6235, 0x1dad7becc2f23ac2, 0x1de26d73f9d764b9,
    0x1e1708d0f84d3de7, 0x1e4ccb0536608d61, 0x1e81fee341fc585d, 0x1eb67e9c127b6e74,
    0x1eec1e43171a4a11, 0x1f2192e9ee706e4b, 0x1f55f7a46a0c89dd, 0x1f8b758d848fac55,
    0x1fc1297872d9cbb5, 0x1ff573d68f903ea2, 0x202ad0cc33744e4b, 0x2060c27fa028b0ef,
    0x2094f31f8832dd2a, 0x20ca2fe76a3f9475, 0x21005df0a267bcc9, 0x2134756ccb01abfb,
    0x216992c7fdc216fa, 0x219ff779fd329cb9, 0x21d3faac3e3fa1f3, 0x2208f9574dcf8a70,
    0x223f37ad21436d0c, 0x227382cc34ca2428, 0x22a8637f41fcad32, 0x22de7c5f127bd87e,
    0x23130dbb6b8d674f, 0x2347d12a4670c123, 0x237dc574d80cf16b, 0x23b29b69070816e3,
    0x23e7424348ca1c9c, 0x241d12d41afca3c3, 0x24522bc490dde65a, 0x2486b6b5b5155ff0,
    0x24bc6463225ab7ec, 0x24f1bebdf578b2f4, 0x25262e6d72d6dfb0, 0x255bba08cf8c979d,
    0x2591544581b7dec2, 0x25c5a956e225d672, 0x25fb13ac9aaf4c0f, 0x2630ec4be0ad8f89,
    0x2665275ed8d8f36c, 0x269a71368f0f3047, 0x26d086c219697e2c, 0x2704a8729fc3ddb7,
    0x2739d28f47b4d525, 0x277023998cd10537, 0x27a42c7ff0054685, 0x27d9379fec069826,
    0x280f8587e7083e30, 0x2843b374f06526de, 0x2878a0522c7e7095, 0x28aec866b79e0cba,
    0x28e33d4032c2c7f5, 0x29180c903f7379f2, 0x294e0fb44f50586e, 0x2982c9d0b1923745,
    0x29b77c44ddf6c516, 0x29ed5b561574765b, 0x2a225915cd68c9f9, 0x2a56ef5b40c2fc77,
    0x2a8cab3210f3bb95, 0x2ac1eaff4a98553d, 0x2af665bf1d3e6a8d, 0x2b2bff2ee48e0530,
    0x2b617f7d4ed8c33e, 0x2b95df5ca28ef40d, 0x2bcb5733cb32b111, 0x2c0116805effaeaa,
    0x2c355c2076bf9a55, 0x2c6ab328946f80ea, 0x2ca0aff95cc5b092, 0x2cd4dbf7b3f71cb7,
    0x2d0a12f5a0f4e3e5, 0x2d404bd984990e6f, 0x2d745ecfe5bf520b, 0x2da97683df2f268d,
    0x2ddfd424d6faf031, 0x2e13e497065cd61f, 0x2e48ddbcc7f40ba6, 0x2e7f152bf9f10e90,
    0x2eb36d3b7c36a91a, 0x2ee8488a5b445360, 0x2f1e5aacf2156838, 0x2f52f8ac174d6123,
    0x2f87b6d71d20b96c, 0x2fbda48ce468e7c7, 0x2ff286d80ec190dc, 0x3027288e1271f513,
    0x305cf2b1970e7258, 0x309217aefe690777, 0x30c69d9abe034955, 0x30fc45016d841baa,
    0x3131ab20e472914a, 0x316615e91d8f359d, 0x319b9b6364f30304, 0x31d1411e1f17e1e3,
    0x32059165a6ddda5b, 0x323af5bf109550f2, 0x3270d9976a5d5297, 0x32a50ffd44f4a73d,
    0x32da53fc9631d10d, 0x3310747ddddf22a8, 0x3344919d5556eb52, 0x3379b604aaaca626,
    0x33b011c2eaabe7d8, 0x33e41633a556e1ce, 0x34191bc08eac9a41, 0x344f62b0b257c0d2,
    0x34839dae6f76d883, 0x34b8851a0b548ea4, 0x34eea6608e29b24d, 0x352327fc58da0f70,
    0x3557f1fb6f10934c, 0x358dee7a4ad4b81f, 0x35c2b50c6ec4f313, 0x35f7624f8a762fd8,
    0x362d3ae36d13bbce, 0x366244ce242c5561, 0x3696d601ad376ab9, 0x36cc8b8218854567,
    0x3701d7314f534b61, 0x37364cfda3281e39, 0x376be03d0bf225c7, 0x37a16c262777579c,
    0x37d5c72fb1552d83, 0x380b38fb9daa78e4, 0x3841039d428a8b8f, 0x38754484932d2e72,
    0x38aa95a5b7f87a0f, 0x38e09d8792fb4c49, 0x3914c4e977ba1f5c, 0x3949f623d5a8a733,
    0x398039d665896880, 0x39b4484bfeebc2a0, 0x39e95a5efea6b347, 0x3a1fb0f6be506019,
    0x3a53ce9a36f23c10, 0x3a88c240c4aecb14, 0x3abef2d0f5da7dd9, 0x3af357c299a88ea7,
    0x3b282db34012b251, 0x3b5e392010175ee6, 0x3b92e3b40a0e9b4f, 0x3bc79ca10c924223,
    0x3bfd83c94fb6d2ac, 0x3c32725dd1d243ac, 0x3c670ef54646d497, 0x3c9cd2b297d889bc,
    0x3cd203af9ee75616, 0x3d06849b86a12b9b, 0x3d3c25c268497682, 0x3d719799812dea11,
    0x3da5fd7fe1796495, 0x3ddb7cdfd9d7bdbb, 0x3e112e0be826d695, 0x3e45798ee2308c3a,
    0x3e7ad7f29abcaf48, 0x3eb0c6f7a0b5ed8d, 0x3ee4f8b588e368f1, 0x3f1a36e2eb1c432d,
    0x3f50624dd2f1a9fc, 0x3f847ae147ae147b, 0x3fb999999999999a, 0x3ff0000000000000,
    0x4024000000000000, 0x4059000000000000, 0x408f400000000000, 0x40c3880000000000,
    0x40f86a0000000000, 0x412e848000000000, 0x416312d000000000, 0x4197d78400000000,
    0x41cdcd6500000000, 0x4202a05f20000000, 0x42374876e8000000, 0x426d1a94a2000000,
    0x42a2309ce5400000, 0x42d6bcc41e900000, 0x430c6bf526340000, 0x4341c37937e08000,
    0x4376345785d8a000, 0x43abc16d674ec800, 0x43e158e460913d00, 0x4415af1d78b58c40,
    0x444b1ae4d6e2ef50, 0x4480f0cf064dd592, 0x44b52d02c7e14af6, 0x44ea784379d99db4,
    0x45208b2a2c280291, 0x4554adf4b7320335, 0x4589d971e4fe8402, 0x45c027e72f1f1281,
    0x45f431e0fae6d721, 0x46293e5939a08cea, 0x465f8def8808b024, 0x4693b8b5b5056e17,
    0x46c8a6e32246c99c, 0x46fed09bead87c03, 0x4733426172c74d82, 0x476812f9cf7920e3,
    0x479e17b84357691b, 0x47d2ced32a16a1b1, 0x48078287f49c4a1d, 0x483d6329f1c35ca5,
    0x48725dfa371a19e7, 0x48a6f578c4e0a061, 0x48dcb2d6f618c879, 0x4911efc659cf7d4c,
    0x49466bb7f0435c9e, 0x497c06a5ec5433c6, 0x49b18427b3b4a05c, 0x49e5e531a0a1c873,
    0x4a1b5e7e08ca3a8f, 0x4a511b0ec57e649a, 0x4a8561d276ddfdc0, 0x4ababa4714957d30,
    0x4af0b46c6cdd6e3e, 0x4b24e1878814c9ce, 0x4b5a19e96a19fc41, 0x4b905031e2503da9,
    0x4bc4643e5ae44d13, 0x4bf97d4df19d6057, 0x4c2fdca16e04b86d, 0x4c63e9e4e4c2f344,
    0x4c98e45e1df3b015, 0x4ccf1d75a5709c1b, 0x4d03726987666191, 0x4d384f03e93ff9f5,
    0x4d6e62c4e38ff872, 0x4da2fdbb0e39fb47, 0x4dd7bd29d1c87a19, 0x4e0dac74463a989f,
    0x4e428bc8abe49f64, 0x4e772ebad6ddc73d, 0x4eacfa698c95390c, 0x4ee21c81f7dd43a7,
    0x4f16a3a275d49491, 0x4f4c4c8b1349b9b5, 0x4f81afd6ec0e1411, 0x4fb61bcca7119916,
    0x4feba2bfd0d5ff5b, 0x502145b7e285bf99, 0x50559725db272f7f, 0x508afcef51f0fb5f,
    0x50c0de1593369d1b, 0x50f5159af8044462, 0x512a5b01b605557b, 0x516078e111c3556d,
    0x5194971956342ac8, 0x51c9bcdfabc1357a, 0x5200160bcb58c16c, 0x52341b8ebe2ef1c7,
    0x526922726dbaae39, 0x529f6b0f092959c7, 0x52d3a2e965b9d81d, 0x53088ba3bf284e24,
    0x533eae8caef261ad, 0x53732d17ed577d0c, 0x53a7f85de8ad5c4f, 0x53ddf67562d8b363,
    0x5412ba095dc7701e, 0x5447688bb5394c25, 0x547d42aea2879f2e, 0x54b249ad2594c37d,
    0x54e6dc186ef9f45c, 0x551c931e8ab87173, 0x5551dbf316b346e8, 0x558652efdc6018a2,
    0x55bbe7abd3781eca, 0x55f170cb642b133f, 0x5625ccfe3d35d80e, 0x565b403dcc834e12,
    0x569108269fd210cb, 0x56c54a3047c694fe, 0x56fa9cbc59b83a3d, 0x5730a1f5b8132466,
    0x5764ca732617ed80, 0x5799fd0fef9de8e0, 0x57d03e29f5c2b18c, 0x58044db473335def,
    0x583961219000356b, 0x586fb969f40042c5, 0x58a3d3e2388029bb, 0x58d8c8dac6a0342a,
    0x590efb1178484135, 0x59435ceaeb2d28c1, 0x59783425a5f872f1, 0x59ae412f0f768fad,
    0x59e2e8bd69aa19cc, 0x5a17a2ecc414a03f, 0x5a4d8ba7f519c84f, 0x5a827748f9301d32,
    0x5ab7151b377c247e, 0x5aecda62055b2d9e, 0x5b22087d4358fc82, 0x5b568a9c942f3ba3,
    0x5b8c2d43b93b0a8c, 0x5bc19c4a53c4e697, 0x5bf6035ce8b6203d, 0x5c2b843422e3a84d,
    0x5c6132a095ce4930, 0x5c957f48bb41db7c, 0x5ccadf1aea12525b, 0x5d00cb70d24b7379,
    0x5d34fe4d06de5057, 0x5d6a3de04895e46d, 0x5da066ac2d5daec4, 0x5dd4805738b51a75,
    0x5e09a06d06e26112, 0x5e400444244d7cab, 0x5e7405552d60dbd6, 0x5ea906aa78b912cc,
    0x5edf485516e7577f, 0x5f138d352e5096af, 0x5f48708279e4bc5b, 0x5f7e8ca3185deb72,
    0x5fb317e5ef3ab327, 0x5fe7dddf6b095ff1, 0x601dd55745cbb7ed, 0x6052a5568b9f52f4,
    0x60874eac2e8727b1, 0x60bd22573a28f19d, 0x60f2357684599702, 0x6126c2d4256ffcc3,
    0x615c73892ecbfbf4, 0x6191c835bd3f7d78, 0x61c63a432c8f5cd6, 0x61fbc8d3f7b3340c,
    0x62315d847ad00087, 0x6265b4e5998400a9, 0x629b221effe500d4, 0x62d0f5535fef2084,
    0x630532a837eae8a5, 0x633a7f5245e5a2cf, 0x63708f936baf85c1, 0x63a4b378469b6732,
    0x63d9e056584240fe, 0x64102c35f729689f, 0x6444374374f3c2c6, 0x647945145230b378,
    0x64af965966bce056, 0x64e3bdf7e0360c36, 0x6518ad75d8438f43, 0x654ed8d34e547314,
    0x6583478410f4c7ec, 0x65b819651531f9e8, 0x65ee1fbe5a7e7861, 0x6622d3d6f88f0b3d,
    0x665788ccb6b2ce0c, 0x668d6affe45f818f, 0x66c262dfeebbb0f9, 0x66f6fb97ea6a9d38,
    0x672cba7de5054486, 0x6761f48eaf234ad4, 0x679671b25aec1d89, 0x67cc0e1ef1a724eb,
    0x680188d357087713, 0x6835eb082cca94d7, 0x686b65ca37fd3a0d, 0x68a11f9e62fe4448,
    0x68d56785fbbdd55a, 0x690ac1677aad4ab1, 0x6940b8e0acac4eaf, 0x6974e718d7d7625a,
    0x69aa20df0dcd3af1, 0x69e0548b68a044d6, 0x6a1469ae42c8560c, 0x6a498419d37a6b8f,
    0x6a7fe52048590673, 0x6ab3ef342d37a408, 0x6ae8eb0138858d0a, 0x6b1f25c186a6f04c,
    0x6b537798f4285630, 0x6b88557f31326bbb, 0x6bbe6adefd7f06aa, 0x6bf302cb5e6f642a,
    0x6c27c37e360b3d35, 0x6c5db45dc38e0c82, 0x6c9290ba9a38c7d1, 0x6cc734e940c6f9c6,
    0x6cfd022390f8b837, 0x6d3221563a9b7323, 0x6d66a9abc9424feb, 0x6d9c5416bb92e3e6,
    0x6dd1b48e353bce70, 0x6e0621b1c28ac20c, 0x6e3baa1e332d728f, 0x6e714a52dffc6799,
    0x6ea59ce797fb817f, 0x6edb04217dfa61df, 0x6f10e294eebc7d2c, 0x6f451b3a2a6b9c76,
    0x6f7a6208b5068394, 0x6fb07d457124123d, 0x6fe49c96cd6d16cc, 0x7019c3bc80c85c7f,
    0x70501a55d07d39cf, 0x708420eb449c8843, 0x70b9292615c3aa54, 0x70ef736f9b3494e9,
    0x7123a825c100dd11, 0x7158922f31411456, 0x718eb6bafd91596b, 0x71c33234de7ad7e3,
    0x71f7fec216198ddc, 0x722dfe729b9ff153, 0x7262bf07a143f6d4, 0x72976ec98994f489,
    0x72cd4a7bebfa31ab, 0x73024e8d737c5f0b, 0x7336e230d05b76cd, 0x736c9abd04725481,
    0x73a1e0b622c774d0, 0x73d658e3ab795204, 0x740bef1c9657a686, 0x74417571ddf6c814,
    0x7475d2ce55747a18, 0x74ab4781ead1989e, 0x74e10cb132c2ff63, 0x75154fdd7f73bf3c,
    0x754aa3d4df50af0b, 0x7580a6650b926d67, 0x75b4cffe4e7708c0, 0x75ea03fde214caf1,
    0x7620427ead4cfed6, 0x7654531e58a03e8c, 0x768967e5eec84e2f, 0x76bfc1df6a7a61bb,
    0x76f3d92ba28c7d15, 0x7728cf768b2f9c5a, 0x775f03542dfb8370, 0x779362149cbd3226,
    0x77c83a99c3ec7eb0, 0x77fe494034e79e5c, 0x7832edc82110c2f9, 0x7867a93a2954f3b8,
    0x789d9388b3aa30a5, 0x78d27c35704a5e67, 0x79071b42cc5cf601, 0x793ce2137f743382,
    0x79720d4c2fa8a031, 0x79a6909f3b92c83d, 0x79dc34c70a777a4d, 0x7a11a0fc668aac70,
    0x7a46093b802d578c, 0x7a7b8b8a6038ad6f, 0x7ab137367c236c65, 0x7ae585041b2c477f,
    0x7b1ae64521f7595e, 0x7b50cfeb353a97db, 0x7b8503e602893dd2, 0x7bba44df832b8d46,
    0x7bf06b0bb1fb384c, 0x7c2485ce9e7a065f, 0x7c59a742461887f6, 0x7c9008896bcf54fa,
    0x7cc40aabc6c32a38, 0x7cf90d56b873f4c7, 0x7d2f50ac6690f1f8, 0x7d63926bc01a973b,
    0x7d987706b0213d0a, 0x7dce94c85c298c4c, 0x7e031cfd3999f7b0, 0x7e37e43c8800759c,
    0x7e6ddd4baa009303, 0x7ea2aa4f4a405be2, 0x7ed754e31cd072da, 0x7f0d2a1be4048f90,
    0x7f423a516e82d9ba, 0x7f76c8e5ca239029, 0x7fac7b1f3cac7433, 0x7fe1ccf385ebc8a0,
];
const PI_HI: f64 = f64::from_bits(0x400921fb54442d18);

// ---- the pieces ------------------------------------------------------

/// The square root the processor computes, correctly rounded.
fn root(x: f64) -> f64 {
    unsafe { _mm_cvtsd_f64(_mm_sqrt_sd(_mm_setzero_pd(), _mm_set_sd(x))) }
}

fn magnitude(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & 0x7FFF_FFFF_FFFF_FFFF)
}

fn with_sign_of(value: f64, sign: f64) -> f64 {
    f64::from_bits((value.to_bits() & 0x7FFF_FFFF_FFFF_FFFF) | (sign.to_bits() & (1 << 63)))
}

/// Two to a whole power that a double can hold as a normal number.
fn two_to(k: i64) -> f64 {
    f64::from_bits(((k + 1023) as u64) << 52)
}

/// A number times two to a whole power, rounded once: exactly when the
/// result is a normal number, to the nearest when it falls among the
/// subnormals, and to an infinity or a zero past either end.
pub(super) fn times_two_to(value: f64, k: i64) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return value;
    }
    let mut bits = value.to_bits();
    let mut e = ((bits >> 52) & 0x7FF) as i64;
    if e == 0 {
        bits = (value * two_to(54)).to_bits();
        e = ((bits >> 52) & 0x7FF) as i64 - 54;
    }
    let e = e.saturating_add(k);
    let rest = bits & 0x800F_FFFF_FFFF_FFFF;
    if e >= 0x7FF {
        with_sign_of(f64::INFINITY, value)
    } else if e > 0 {
        f64::from_bits(rest | (e as u64) << 52)
    } else if e < -53 {
        with_sign_of(0.0, value)
    } else {
        // Among the subnormals: fifty-four places up, where it is exact,
        // and down again in one multiplication, which rounds.
        f64::from_bits(rest | ((e + 54) as u64) << 52) * two_to(-54)
    }
}

/// The whole number nearest x, halves away from nought, for an x far
/// inside what an i64 holds.
fn nearest(x: f64) -> f64 {
    (if x < 0.0 { x - 0.5 } else { x + 0.5 }) as i64 as f64
}

/// A product and what rounding it lost, so that the two together are the
/// exact product: each factor is split into two halves of twenty-six
/// bits, whose four products are exact. For factors whose product neither
/// overflows nor underflows.
fn exact_product(a: f64, b: f64) -> (f64, f64) {
    const SPLIT: f64 = 134217729.0; // 2^27 + 1
    let p = a * b;
    let (t, u) = (a * SPLIT, b * SPLIT);
    let (ah, bh) = (t - (t - a), u - (u - b));
    let (al, bl) = (a - ah, b - bh);
    (p, ((ah * bh - p) + ah * bl + al * bh) + al * bl)
}

/// A sum and what rounding it lost, for a first term at least as large
/// as the second.
fn exact_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    (s, b - (s - a))
}

/// The same for two terms of any sizes.
fn exact_sum_any(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let b_seen = s - a;
    (s, (a - (s - b_seen)) + (b - b_seen))
}

/// A quotient of two numbers each held as a large piece and a small one,
/// as a quotient and what is to be added to it: the division's own
/// rounding is found from the exact product of quotient and divisor, and
/// taken out.
fn divide(n: f64, n_small: f64, d: f64, d_small: f64) -> (f64, f64) {
    let (n, n_small) = exact_sum(n, n_small);
    let (d, d_small) = exact_sum(d, d_small);
    let q = n / d;
    let (p, p_lost) = exact_product(q, d);
    (q, ((((n - p) - p_lost) + n_small) - q * d_small) / d)
}

/// A sum a + b x + c x^2 + ... from the highest coefficient down.
fn series(x: f64, coefficients: &[f64]) -> f64 {
    let mut sum = 0.0;
    for &c in coefficients.iter().rev() {
        sum = sum * x + c;
    }
    sum
}

// ---- exp -------------------------------------------------------------

/// 1/2!, 1/3! ... 1/14!: e^r - 1 - r over r^2.
const EXP: [f64; 13] = [
    1.0 / 2.0, 1.0 / 6.0, 1.0 / 24.0, 1.0 / 120.0, 1.0 / 720.0, 1.0 / 5040.0, 1.0 / 40320.0,
    1.0 / 362880.0, 1.0 / 3628800.0, 1.0 / 39916800.0, 1.0 / 479001600.0, 1.0 / 6227020800.0,
    1.0 / 87178291200.0,
];

/// e^x for a finite x between the underflow and overflow limits, as
/// (high + low) 2^k with high + low between the square roots of a half
/// and of two.
///
/// x = k ln 2 + r with k whole and |r| <= ln(2)/2, so e^x = 2^k e^r, and
/// e^r is its power series. k ln 2 is taken off in two steps - the short
/// piece exactly, then the rest - and what the second step's rounding
/// lost is carried into the series' small terms. The answer is kept in
/// two pieces because the hyperbolic functions subtract from it.
fn exp_pieces(x: f64) -> (f64, f64, i64) {
    let k = nearest(x * INV_LN2);
    let high = x - k * LN2_SHORT;
    let low = k * LN2_REST;
    let r = high - low;
    let lost = (high - r) - low;
    let (first, first_lost) = exact_sum(1.0, r);
    let (high, low) = exact_sum(first, first_lost + (r * r * series(r, &EXP) + lost));
    (high, low, k as i64)
}

fn exp_reduced(x: f64) -> f64 {
    let (high, low, k) = exp_pieces(x);
    times_two_to(high + low, k)
}

/// The largest x whose exponential is a double, and the smallest whose
/// exponential is not zero.
const EXP_MOST: f64 = 709.782712893384;
const EXP_LEAST: f64 = -745.1332191019412;

#[unsafe(no_mangle)]
pub extern "C" fn exp(x: f64) -> f64 {
    if x.is_nan() {
        return failed(EDOM, x);
    }
    if x > EXP_MOST {
        return if x.is_infinite() { x } else { failed(ERANGE, f64::INFINITY) };
    }
    if x < EXP_LEAST {
        return 0.0;
    }
    exp_reduced(x)
}

// ---- log and log10 ---------------------------------------------------

/// 2/3, 2/5, 2/7 ... : what follows 2s in 2 atanh(s), over s^3.
const ATANH: [f64; 13] = [
    2.0 / 3.0, 2.0 / 5.0, 2.0 / 7.0, 2.0 / 9.0, 2.0 / 11.0, 2.0 / 13.0, 2.0 / 15.0, 2.0 / 17.0,
    2.0 / 19.0, 2.0 / 21.0, 2.0 / 23.0, 2.0 / 25.0, 2.0 / 27.0,
];

/// A positive finite double as 2^e (1 + f) with 1 + f between the square
/// roots of a half and of two, and ln(1 + f) as f less a correction.
///
/// ln(1 + f) = 2 atanh(s) for s = f / (2 + f). The series' first term 2s
/// is f - s f, so the logarithm is f - s (f - R), with R the rest of the
/// series over s: f is exact, and the correction is small beside it, so
/// its rounding costs little. The two are handed back apart, for the
/// caller to add in whatever order loses least.
fn log_parts(x: f64) -> (f64, f64, f64) {
    let mut bits = x.to_bits();
    let mut e = 0i64;
    if bits >> 52 == 0 {
        // A subnormal, brought up where its exponent can be read.
        bits = (x * two_to(54)).to_bits();
        e = -54;
    }
    e += (bits >> 52) as i64 - 1023;
    let mut m = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | 0x3FF0_0000_0000_0000);
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let f = m - 1.0;
    let s = f / (2.0 + f);
    let z = s * s;
    let rest = z * series(z, &ATANH);
    (e as f64, f, s * (f - rest))
}

/// What the two logarithms say of an argument that has none, or none
/// worth computing: a NaN, a negative number, a zero, an infinity.
fn log_special(x: f64) -> Option<f64> {
    if x.is_nan() || x < 0.0 {
        return Some(failed(EDOM, if x.is_nan() { x } else { INDEFINITE }));
    }
    if x == 0.0 {
        return Some(failed(ERANGE, f64::NEG_INFINITY));
    }
    if x.is_infinite() { Some(x) } else { None }
}

#[unsafe(no_mangle)]
pub extern "C" fn log(x: f64) -> f64 {
    if let Some(answer) = log_special(x) {
        return answer;
    }
    let (e, f, correction) = log_parts(x);
    let (sum, lost) = exact_sum_any(e * LN2_SHORT, f);
    sum + ((lost + e * LN2_REST) - correction)
}

#[unsafe(no_mangle)]
pub extern "C" fn log10(x: f64) -> f64 {
    if let Some(answer) = log_special(x) {
        return answer;
    }
    let (e, f, correction) = log_parts(x);
    // (f - correction) / ln 10, the large product exactly.
    let (p, p_lost) = exact_product(f, INV_LN10_HI);
    let (sum, lost) = exact_sum_any(e * LOG10_2_SHORT, p);
    let y = sum + (((lost + p_lost) + e * LOG10_2_REST) + (f * INV_LN10_LO - correction * INV_LN10_HI));
    // The double nearest a power of ten has that power for its logarithm
    // once rounded (anything else is less than half a unit in the last
    // place away), and a sum of rounded terms can miss it by one place.
    // (Of a normal number: a subnormal is nearest its power of ten only
    // loosely, and its logarithm is what the sum says.)
    let n = nearest(y);
    if n != 0.0 && x >= f64::MIN_POSITIVE && magnitude(y - n) < 1e-9 {
        let i = n as i64 + 323;
        if (0..POWERS_OF_TEN.len() as i64).contains(&i) && POWERS_OF_TEN[i as usize] == x.to_bits() {
            return n;
        }
    }
    y
}

// ---- tan -------------------------------------------------------------

/// Sixty-four bits of 2/pi starting at the i-th after the point (the
/// first is 1). Before the point there is nothing, and past the table
/// nothing is asked for.
fn two_over_pi_bits(i: i64) -> u64 {
    let word = |n: i64| if (0..TWO_OVER_PI.len() as i64).contains(&n) { TWO_OVER_PI[n as usize] } else { 0 };
    let before = i - 1;
    let (index, within) = (before.div_euclid(64), before.rem_euclid(64) as u32);
    if within == 0 { word(index) } else { word(index) << within | word(index + 1) >> (64 - within) }
}

/// A finite x as n quarter turns and a remainder: x = n pi/2 + r with
/// |r| <= pi/4, r as a double and what the double left out, and n's last
/// two bits.
///
/// x is a whole number m times 2^e. Of 2/pi's bits, those that times m
/// 2^e come to a multiple of four change nothing, so the product is taken
/// with the 256 bits that follow them, in whole-number arithmetic: its
/// top two bits are n's, and the rest is the fraction of a quarter turn,
/// good to some 190 bits however close x lies to a multiple of pi/2.
fn quarter_turns(x: f64) -> (u32, f64, f64) {
    let a = magnitude(x);
    if a <= PIO4_HI {
        return (0, x, 0.0);
    }
    let bits = a.to_bits();
    let e = (bits >> 52) as i64 - 1075;
    let m = (bits & 0x000F_FFFF_FFFF_FFFF) | (1 << 52);
    // 2/pi's bits e-1 .. e+254, as four words, and their product with m
    // below 2^256.
    let mut product = [0u64; 4];
    let mut carry = 0u128;
    for limb in (0..4).rev() {
        let t = two_over_pi_bits(e - 1 + 64 * limb as i64) as u128 * m as u128 + carry;
        product[limb] = t as u64;
        carry = t >> 64;
    }
    let mut n = (product[0] >> 62) as u32;
    // The fraction, 254 bits; above a half it is taken from one, and the
    // count goes up: the remainder is then negative.
    let mut f = [product[0] << 2 | product[1] >> 62, product[1] << 2 | product[2] >> 62, product[2] << 2 | product[3] >> 62];
    let negative = f[0] >> 63 != 0;
    if negative {
        n = n.wrapping_add(1);
        let mut borrow = 1u64;
        for limb in (0..3).rev() {
            let (v, b) = (!f[limb]).overflowing_add(borrow);
            f[limb] = v;
            borrow = b as u64;
        }
    }
    // Its leading bits as a double and the next ones as another.
    let mut shift = 0u32;
    while shift < 128 && f[0] >> 63 == 0 {
        f = [f[0] << 1 | f[1] >> 63, f[1] << 1 | f[2] >> 63, f[2] << 1];
        shift += 1;
    }
    let scale = two_to(-64 - shift as i64);
    let high = (f[0] >> 11) as f64 * two_to(11) * scale;
    let low = (((f[0] & 0x7FF) << 42 | f[1] >> 22) as f64) * two_to(-42) * scale;
    // Times pi/2, keeping what each product's rounding lost.
    let (p, lost) = exact_product(high, PIO2_HI);
    let rest = lost + (high * PIO2_LO + low * PIO2_HI);
    let r = p + rest;
    let rr = (p - r) + rest;
    let quadrant = if x < 0.0 { n.wrapping_neg() } else { n } & 3;
    let back = negative != (x < 0.0);
    if back { (quadrant, -r, -rr) } else { (quadrant, r, rr) }
}

/// -1/3!, 1/5! ... : (sin r - r) over r^3, and 1/4!, -1/6! ... :
/// (cos r - 1 + r^2/2) over r^4, far enough for |r| <= pi/4.
const SIN: [f64; 12] = [
    -1.0 / 6.0, 1.0 / 120.0, -1.0 / 5040.0, 1.0 / 362880.0, -1.0 / 39916800.0, 1.0 / 6227020800.0,
    -1.0 / 1307674368000.0, 1.0 / 355687428096000.0, -1.0 / 121645100408832000.0,
    1.0 / 51090942171709440000.0, -1.0 / 25852016738884976640000.0, 1.0 / 15511210043330985984000000.0,
];
const COS: [f64; 12] = [
    1.0 / 24.0, -1.0 / 720.0, 1.0 / 40320.0, -1.0 / 3628800.0, 1.0 / 479001600.0, -1.0 / 87178291200.0,
    1.0 / 20922789888000.0, -1.0 / 6402373705728000.0, 1.0 / 2432902008176640000.0,
    -1.0 / 1124000727777607680000.0, 1.0 / 620448401733239439360000.0, -1.0 / 403291461126605635584000000.0,
];

#[unsafe(no_mangle)]
pub extern "C" fn tan(x: f64) -> f64 {
    if x.is_nan() || x.is_infinite() {
        return failed(EDOM, if x.is_nan() { x } else { INDEFINITE });
    }
    if magnitude(x) < two_to(-27) {
        // The tangent of so small an angle is the angle, minus nought
        // included.
        return x;
    }
    let (quadrant, r, rr) = quarter_turns(x);
    // sin(r + rr) as r and a small piece, cos(r + rr) as 1 - r^2/2 and a
    // small piece: the second part of the remainder moves the sine by rr
    // cos r and the cosine by -rr sin r, near enough rr (1 - r^2/2) and
    // -rr r. The square is taken exactly, its half being most of what
    // the cosine is less than one by.
    let (z, z_lost) = exact_product(r, r);
    let sine_small = r * z * series(z, &SIN) + rr * (1.0 - 0.5 * z);
    let (cosine, cosine_lost) = exact_sum(1.0, -0.5 * z);
    let cosine_small = cosine_lost + ((z * z * series(z, &COS) - r * rr) - 0.5 * z_lost);
    let (q, q_small) = if quadrant & 1 == 0 {
        divide(r, sine_small, cosine, cosine_small)
    } else {
        divide(-cosine, -cosine_small, r, sine_small)
    };
    q + q_small
}

// ---- atan, asin, acos ------------------------------------------------

/// -1/3, 1/5, -1/7 ... : (atan t - t) over t^3, far enough for
/// |t| <= tan(pi/8).
const ATAN: [f64; 22] = [
    -1.0 / 3.0, 1.0 / 5.0, -1.0 / 7.0, 1.0 / 9.0, -1.0 / 11.0, 1.0 / 13.0, -1.0 / 15.0, 1.0 / 17.0,
    -1.0 / 19.0, 1.0 / 21.0, -1.0 / 23.0, 1.0 / 25.0, -1.0 / 27.0, 1.0 / 29.0, -1.0 / 31.0, 1.0 / 33.0,
    -1.0 / 35.0, 1.0 / 37.0, -1.0 / 39.0, 1.0 / 41.0, -1.0 / 43.0, 1.0 / 45.0,
];

/// tan(pi/8), the square root of two less one.
const TAN_PIO8: f64 = 0.41421356237309503;

/// atan of a number from nought to one, itself a large piece and a small
/// one, as two pieces to add. Above tan(pi/8) it is pi/4 and the
/// arctangent of (a - 1)/(a + 1), which lies within tan(pi/8) of nought
/// either way.
fn atan_to_one(a: f64, a_small: f64) -> (f64, f64) {
    // The slope at t is 1/(1 + t^2): that is what the small piece moves
    // the answer by.
    let near_nought = |t: f64, t_small: f64| {
        let z = t * t;
        (t, t * z * series(z, &ATAN) + t_small / (1.0 + z))
    };
    if a <= TAN_PIO8 {
        return near_nought(a, a_small);
    }
    let (less, less_lost) = exact_sum(-1.0, a);
    let (more, more_lost) = exact_sum(1.0, a);
    let (t, t_small) = divide(less, less_lost + a_small, more, more_lost + a_small);
    let (t, t_small) = near_nought(t, t_small);
    let (sum, lost) = exact_sum(PIO4_HI, t);
    (sum, (lost + PIO4_LO) + t_small)
}

#[unsafe(no_mangle)]
pub extern "C" fn atan(x: f64) -> f64 {
    if x.is_nan() {
        return failed(EDOM, x);
    }
    let a = magnitude(x);
    let r = if a > two_to(60) {
        // So large, an infinity included, that the quarter turn it falls
        // short of is short by less than the last place.
        PIO2_HI
    } else if a > 1.0 {
        // Past one, a quarter turn less the arctangent of the reciprocal.
        let (inverse, inverse_small) = divide(1.0, 0.0, a, 0.0);
        let (part, part_small) = atan_to_one(inverse, inverse_small);
        let (sum, lost) = exact_sum(PIO2_HI, -part);
        sum + ((lost + PIO2_LO) - part_small)
    } else {
        let (part, part_small) = atan_to_one(a, 0.0);
        part + part_small
    };
    with_sign_of(r, x)
}

/// asin of a number within a half of nought, by its series: the number
/// itself, and what is to be added to it.
fn asin_small(x: f64) -> f64 {
    let z = x * x;
    x * z * series(z, &ASIN)
}

/// The arcsine of the square root of w, for w up to a quarter, as the
/// root and what is to be added to it: what both functions come to near
/// one, where asin x = pi/2 - 2 asin sqrt((1 - x)/2). The root is
/// rounded, and what it is out by is found from its exact square and put
/// back, times the arcsine's slope there, 1/sqrt(1 - w).
fn asin_root(w: f64) -> (f64, f64) {
    let s = root(w);
    if s == 0.0 {
        return (0.0, 0.0);
    }
    let (square, lost) = exact_product(s, s);
    let out = ((w - square) - lost) / (2.0 * s);
    (s, asin_small(s) + out / root(1.0 - w))
}

#[unsafe(no_mangle)]
pub extern "C" fn asin(x: f64) -> f64 {
    let a = magnitude(x);
    if !(a <= 1.0) {
        return failed(EDOM, if x.is_nan() { x } else { INDEFINITE });
    }
    if a <= 0.5 {
        return x + asin_small(x);
    }
    let (s, small) = asin_root((1.0 - a) * 0.5);
    let (sum, lost) = exact_sum(PIO2_HI, -2.0 * s);
    with_sign_of(sum + ((lost + PIO2_LO) - 2.0 * small), x)
}

#[unsafe(no_mangle)]
pub extern "C" fn acos(x: f64) -> f64 {
    let a = magnitude(x);
    if !(a <= 1.0) {
        return failed(EDOM, if x.is_nan() { x } else { INDEFINITE });
    }
    if a <= 0.5 {
        let (sum, lost) = exact_sum(PIO2_HI, -x);
        return sum + ((lost + PIO2_LO) - asin_small(x));
    }
    let (s, small) = asin_root((1.0 - a) * 0.5);
    if x > 0.0 {
        return 2.0 * s + 2.0 * small;
    }
    let (sum, lost) = exact_sum(PI_HI, -2.0 * s);
    sum + ((lost + PI_LO) - 2.0 * small)
}

// ---- sinh, cosh, tanh ------------------------------------------------

/// 1/3!, 1/5! ... : (sinh x - x) over x^3, and 1/2!, 1/4! ... : (cosh x
/// - 1) over x^2, far enough for |x| <= 1.
const SINH: [f64; 11] = [
    1.0 / 6.0, 1.0 / 120.0, 1.0 / 5040.0, 1.0 / 362880.0, 1.0 / 39916800.0, 1.0 / 6227020800.0,
    1.0 / 1307674368000.0, 1.0 / 355687428096000.0, 1.0 / 121645100408832000.0,
    1.0 / 51090942171709440000.0, 1.0 / 25852016738884976640000.0,
];
const COSH: [f64; 11] = [
    1.0 / 2.0, 1.0 / 24.0, 1.0 / 720.0, 1.0 / 40320.0, 1.0 / 3628800.0, 1.0 / 479001600.0,
    1.0 / 87178291200.0, 1.0 / 20922789888000.0, 1.0 / 6402373705728000.0,
    1.0 / 2432902008176640000.0, 1.0 / 51090942171709440000.0 / 22.0,
];

/// The largest x whose hyperbolic sine and cosine are doubles.
const HYPERBOLIC_MOST: f64 = 710.4758600739439;

/// (e^a + sign e^-a) / 2 for a >= 1, where the two do not cancel.
fn half_exponentials(a: f64, sign: f64) -> f64 {
    let (high, low, k) = exp_pieces(a);
    if k > 60 {
        // The smaller term is far below the larger one's last place, and
        // e^a alone may be too large to hold though half of it is not.
        return times_two_to(high + low, k - 1);
    }
    let half = two_to(k - 1);
    let (high, low) = (high * half, low * half);
    high + (low + sign * (0.25 / high))
}

#[unsafe(no_mangle)]
pub extern "C" fn sinh(x: f64) -> f64 {
    if x.is_nan() {
        return failed(EDOM, x);
    }
    let a = magnitude(x);
    if a > HYPERBOLIC_MOST {
        return with_sign_of(if a.is_infinite() { a } else { failed(ERANGE, f64::INFINITY) }, x);
    }
    if a < 1.0 {
        let z = x * x;
        return x + x * z * series(z, &SINH);
    }
    with_sign_of(half_exponentials(a, -1.0), x)
}

#[unsafe(no_mangle)]
pub extern "C" fn cosh(x: f64) -> f64 {
    if x.is_nan() {
        return failed(EDOM, x);
    }
    let a = magnitude(x);
    if a > HYPERBOLIC_MOST {
        return if a.is_infinite() { a } else { failed(ERANGE, f64::INFINITY) };
    }
    if a < 1.0 {
        let z = x * x;
        return 1.0 + z * series(z, &COSH);
    }
    half_exponentials(a, 1.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn tanh(x: f64) -> f64 {
    if x.is_nan() {
        return failed(EDOM, x);
    }
    let a = magnitude(x);
    let r = if a < 1.0 {
        // sinh over cosh, each from its series.
        let z = a * a;
        let (q, q_small) = divide(a, a * z * series(z, &SINH), 1.0, z * series(z, &COSH));
        q + q_small
    } else if a > 20.0 {
        1.0
    } else {
        // (1 - t) / (1 + t) for t = e^-2a, which is small.
        let (high, low, k) = exp_pieces(-2.0 * a);
        let (t, t_small) = (high * two_to(k), low * two_to(k));
        let (less, less_lost) = exact_sum(1.0, -t);
        let (more, more_lost) = exact_sum(1.0, t);
        let (q, q_small) = divide(less, less_lost - t_small, more, more_lost + t_small);
        q + q_small
    };
    with_sign_of(r, x)
}

// ---- _hypot, frexp, ceil ---------------------------------------------

/// The length of the hypotenuse, without the squares overflowing or
/// vanishing on the way: both sides are scaled by the larger one's power
/// of two, the root taken, and the root then moved by what its exact
/// square is out by.
#[unsafe(no_mangle)]
pub extern "C" fn _hypot(x: f64, y: f64) -> f64 {
    let (mut a, mut b) = (magnitude(x), magnitude(y));
    if a.is_infinite() || b.is_infinite() {
        return f64::INFINITY;
    }
    if a.is_nan() || b.is_nan() {
        return if a.is_nan() { x } else { y };
    }
    if a < b {
        (a, b) = (b, a);
    }
    if b == 0.0 {
        return a;
    }
    let mut bits = a.to_bits();
    let mut e = 0i64;
    if bits >> 52 == 0 {
        bits = (a * two_to(54)).to_bits();
        e = -54;
    }
    e += (bits >> 52) as i64 - 1023;
    let larger = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | 0x3FF0_0000_0000_0000);
    let smaller = times_two_to(b, -e);
    if smaller < two_to(-60) {
        // Too small to move the larger one's last place.
        return a;
    }
    let h = times_two_to(scaled_hypot(larger, smaller), e);
    if h.is_infinite() { failed(ERANGE, h) } else { h }
}

/// sqrt(a^2 + b^2) for a between one and two and b no larger.
fn scaled_hypot(a: f64, b: f64) -> f64 {
    let h = root(a * a + b * b);
    let (aa, aa_lost) = exact_product(a, a);
    let (bb, bb_lost) = exact_product(b, b);
    let (hh, hh_lost) = exact_product(h, h);
    let out = ((aa - hh) + bb) + ((aa_lost + bb_lost) - hh_lost);
    h + out / (2.0 * h)
}

/// A number times two to a whole power, as Windows' runtime has it: an
/// answer too large is an infinity and ERANGE, and one among the
/// subnormals has the bits that do not fit dropped, not rounded - 1.5
/// times the smallest double is the smallest double, where the
/// processor's own multiplication would say twice it.
#[unsafe(no_mangle)]
pub extern "C" fn ldexp(value: f64, exponent: i32) -> f64 {
    if value.is_nan() {
        return failed(EDOM, value);
    }
    if value == 0.0 || value.is_infinite() {
        return value;
    }
    let mut bits = value.to_bits();
    let mut e = ((bits >> 52) & 0x7FF) as i64;
    if e == 0 {
        bits = (value * two_to(54)).to_bits();
        e = ((bits >> 52) & 0x7FF) as i64 - 54;
    }
    let e = e + exponent as i64;
    let sign = bits & (1 << 63);
    let fraction = bits & 0x000F_FFFF_FFFF_FFFF;
    if e >= 0x7FF {
        return failed(ERANGE, f64::from_bits(sign | 0x7FF0_0000_0000_0000));
    }
    if e > 0 {
        return f64::from_bits(sign | (e as u64) << 52 | fraction);
    }
    let down = 1 - e;
    f64::from_bits(sign | if down > 52 { 0 } else { (fraction | 1 << 52) >> down })
}

/// A number as a fraction from a half up to one and a power of two. An
/// infinity and a NaN have neither: Windows answers them with a NaN and
/// a power of -1, and leaves EDOM.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn frexp(x: f64, power: *mut i32) -> f64 {
    let give = |e: i32| {
        if !power.is_null() {
            unsafe { *power = e };
        }
    };
    if x.is_nan() || x.is_infinite() {
        give(-1);
        return failed(EDOM, if x.is_nan() { x } else { INDEFINITE });
    }
    if x == 0.0 {
        give(0);
        return 0.0;
    }
    let mut bits = x.to_bits();
    let mut e = 0i64;
    if (bits >> 52) & 0x7FF == 0 {
        bits = (x * two_to(54)).to_bits();
        e = -54;
    }
    e += ((bits >> 52) & 0x7FF) as i64 - 1022;
    give(e as i32);
    f64::from_bits((bits & 0x800F_FFFF_FFFF_FFFF) | 0x3FE0_0000_0000_0000)
}

/// The smallest whole number not below x, on the bits: the fraction is
/// cleared, and a positive number that had one goes up by one.
#[unsafe(no_mangle)]
pub extern "C" fn ceil(x: f64) -> f64 {
    let bits = x.to_bits();
    let exponent = ((bits >> 52) & 0x7FF) as i64 - 1023;
    if exponent >= 52 {
        return x; // whole already, or infinite, or a NaN
    }
    let negative = bits >> 63 != 0;
    if exponent < 0 {
        // Within one of nought: nought keeps its sign, a negative number
        // becomes minus nought, a positive one becomes one.
        return if x == 0.0 { x } else if negative { -0.0 } else { 1.0 };
    }
    let fraction = 0x000F_FFFF_FFFF_FFFFu64 >> exponent;
    if bits & fraction == 0 {
        return x;
    }
    let whole = f64::from_bits(bits & !fraction);
    if negative { whole } else { whole + 1.0 }
}

#[unsafe(no_mangle)]
pub extern "C" fn ceilf(x: f32) -> f32 {
    let bits = x.to_bits();
    let exponent = ((bits >> 23) & 0xFF) as i32 - 127;
    if exponent >= 23 {
        return x;
    }
    let negative = bits >> 31 != 0;
    if exponent < 0 {
        return if x == 0.0 { x } else if negative { -0.0 } else { 1.0 };
    }
    let fraction = 0x007F_FFFFu32 >> exponent;
    if bits & fraction == 0 {
        return x;
    }
    let whole = f32::from_bits(bits & !fraction);
    if negative { whole } else { whole + 1.0 }
}
