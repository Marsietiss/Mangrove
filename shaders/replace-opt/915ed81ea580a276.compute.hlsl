// 915ed81ea580a276, compute: scattering_transmittance_system:CS_Gather_Classified_3_255b235d_Wrapped

#include "view_heap_layout.hlsli"
static uint _800;
static bool _11839;

static const uint _75[75] = { 0u, 2u, 1u, 3u, 0u, 0u, 0u, 1056964608u, 0u, 0u, 0u, 1056964608u, 0u, 0u, 0u, 1056964608u, 1056964608u, 1056964608u, 0u, 1056964608u, 0u, 1056964608u, 0u, 1056964608u, 1056964608u, 1056964608u, 1056964608u, 1056964608u, 0u, 0u, 0u, 3212902400u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u, 3214868480u };

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);

SamplerState samp0 : register(s0, space0);
SamplerState samp1 : register(s1, space0);
SamplerState samp2 : register(s2, space0);
SamplerState samp3 : register(s3, space0);
SamplerState samp4 : register(s4, space0);
SamplerState samp5 : register(s5, space0);
SamplerState samp6 : register(s6, space0);
SamplerComparisonState samp7 : register(s7, space0);

ByteAddressBuffer heap_bab(uint i) { ByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
Buffer<float4> heap_buf(uint i) { Buffer<float4> r = ResourceDescriptorHeap[i]; return r; }
Texture2D<float4> heap_tex2d(uint i) { Texture2D<float4> r = ResourceDescriptorHeap[i]; return r; }
Texture2D<uint4> heap_tex2du(uint i) { Texture2D<uint4> r = ResourceDescriptorHeap[i]; return r; }
Texture2DArray<float4> heap_tex2darr(uint i) { Texture2DArray<float4> r = ResourceDescriptorHeap[i]; return r; }
Texture3D<float4> heap_tex3d(uint i) { Texture3D<float4> r = ResourceDescriptorHeap[i]; return r; }
Texture3D<uint4> heap_tex3du(uint i) { Texture3D<uint4> r = ResourceDescriptorHeap[i]; return r; }
Texture1D<float4> heap_tex1d(uint i) { Texture1D<float4> r = ResourceDescriptorHeap[i]; return r; }
RWTexture3D<float4> heap_rwtex3d(uint i) { RWTexture3D<float4> r = ResourceDescriptorHeap[i]; return r; }
RWTexture2D<float4> heap_rwtex2d(uint i) { RWTexture2D<float4> r = ResourceDescriptorHeap[i]; return r; }



static uint3 gl_WorkGroupID;
static uint gl_LocalInvocationIndex;
struct SPIRV_Cross_Input
{
    uint3 gl_WorkGroupID : SV_GroupID;
    uint gl_LocalInvocationIndex : SV_GroupIndex;
};

uint spvPackHalf2x16(float2 value)
{
    uint2 Packed = f32tof16(value);
    return Packed.x | (Packed.y << 16);
}

float2 spvUnpackHalf2x16(uint value)
{
    return f16tof32(uint2(value & 0xffff, value >> 16));
}

void comp_main()
{
    uint4 _96 = ud[1u];
    uint _101 = WaveReadLaneFirst(gl_LocalInvocationIndex);
    uint _106 = (_101 & 4294967264u) + WaveGetLaneIndex();
    uint _112 = _96.y;
    uint _113 = _96.x;
    uint _127 = asuint(asfloat(table_lists.Load<uint>((((((_113 + 3232u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
    bool _131 = (_127 >> 31u) != 0u;
    uint _135 = _131 ? (_127 << 4u) : 0u;
    uint _136 = min((_131 ? HEAP_VIEW_SLOT : _127), NULL_SLOT);
    uint _143 = ((_135 + 432u)) >> 2u;
    precise float2 _152 = asfloat(heap_bab(_136).Load<uint2>(_143 * 4 + 0));
    uint _158 = ((_135 + 2400u)) >> 2u;
    precise float4 _171 = asfloat(heap_bab(_136).Load<uint4>(_158 * 4 + 0));
    uint _173 = asuint(_171.w);
    uint _177 = ((_135 + 2416u)) >> 2u;
    precise float2 _184 = asfloat(heap_bab(_136).Load<uint2>(_177 * 4 + 0));
    uint _198 = asuint(asfloat(table_lists.Load<uint>((((((_112 + 64u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
    bool _200 = (_198 >> 31u) != 0u;
    uint _203 = min((_200 ? HEAP_VIEW_SLOT : _198), NULL_SLOT);
    uint _214 = _200 ? (_198 << 4u) : asuint(asfloat(view_shifts.Load<uint>((((min(_198, 2097151u) << 2u)) >> 2u) * 4 + 0)));
    uint _215 = 40u + _214;
    uint _224 = 44u + _214;
    uint _233 = 48u + _214;
    uint _242 = 52u + _214;
    precise float _250 = asfloat(heap_bab(_203).Load<uint>(((_242) >> 2u) * 4 + 0));
    uint _252 = 68u + _214;
    uint _261 = 72u + _214;
    uint _279 = asuint(asfloat(table_lists.Load<uint>((((((_113 + 288u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
    bool _281 = (_279 >> 31u) != 0u;
    uint _284 = min((_281 ? HEAP_VIEW_SLOT : _279), NULL_SLOT);
    uint _294 = _281 ? (_279 << 4u) : asuint(asfloat(view_shifts.Load<uint>((((min(_279, 2097151u) << 2u)) >> 2u) * 4 + 0)));
    uint _295 = 900u + _294;
    uint _305 = 904u + _294;
    uint _315 = 16u + _214;
    uint _324 = 20u + _214;
    uint _333 = 24u + _214;
    uint _342 = 28u + _214;
    uint _351 = 32u + _214;
    uint _360 = 36u + _214;
    uint _371 = asuint(asfloat(heap_bab(_284).Load<uint>(((_295) >> 2u) * 4 + 0))) + 4294967295u;
    uint _374 = asuint(asfloat(heap_bab(_284).Load<uint>(((_305) >> 2u) * 4 + 0))) + 4294967295u;
    uint _393 = WaveReadLaneFirst(asuint(heap_buf(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 32u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).Load(min((((asuint(_184.x) * asuint(_184.y)) * 3u) + (gl_WorkGroupID.x + _96.w)), 134217727u)).x));
    uint _401 = (((_393 >> 8u) & 255u) << 2u) + ((_106 / 8u) % 4u);
    uint _402 = ((_393 << 3u) & 2040u) + (_106 % 8u);
    uint _403 = _401 << 1u;
    uint _414 = min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 160u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT);
    precise float4 _418 = heap_tex2d(_414).Load(int3(uint2(_402, _401), 0u));
    precise float _421 = _418.y;
    uint _422 = asuint(_421);
    uint _423 = _402 << 1u;
    uint _437 = uint((2863311531ull * uint64_t(_402)) >> 32ull) >> 1u;
    uint _438 = uint((2863311531ull * uint64_t(_401)) >> 32ull) >> 1u;
    uint _440 = (_437 << 1u) + _437;
    uint _442 = (_438 << 1u) + _438;
    uint _443 = 1u + _440;
    precise float4 _444 = heap_tex2d(_414).Load(int3(uint2(_440, _442), 0u));
    precise float _446 = _444.y;
    uint _448 = 2u + _440;
    uint _449 = 1u + _442;
    uint _450 = 2u + _442;
    precise float4 _451 = heap_tex2d(_414).Load(int3(uint2(_443, _442), 0u));
    precise float _453 = _451.y;
    uint _454 = asuint(_453);
    precise float4 _455 = heap_tex2d(_414).Load(int3(uint2(_448, _442), 0u));
    precise float _457 = _455.y;
    uint _458 = asuint(_457);
    precise float4 _459 = heap_tex2d(_414).Load(int3(uint2(_440, _449), 0u));
    precise float _461 = _459.y;
    uint _462 = asuint(_461);
    precise float4 _463 = heap_tex2d(_414).Load(int3(uint2(_443, _449), 0u));
    precise float _465 = _463.y;
    uint _466 = asuint(_465);
    uint _467 = uint(_418.x);
    bool _469 = 2u == _467;
    bool _470 = 3u == _467;
    uint _474 = (_470 || _469) ? (1u | _403) : _403;
    precise float4 _475 = heap_tex2d(_414).Load(int3(uint2(_440, _450), 0u));
    precise float _477 = _475.y;
    uint _478 = asuint(_477);
    precise float4 _479 = heap_tex2d(_414).Load(int3(uint2(_448, _449), 0u));
    precise float _481 = _479.y;
    uint _482 = asuint(_481);
    precise float4 _483 = heap_tex2d(_414).Load(int3(uint2(_443, _450), 0u));
    precise float _485 = _483.y;
    uint _486 = asuint(_485);
    uint _487 = _470 ? _423 : ((_469 || (1u == _467)) ? (1u | _423) : _423);
    precise float4 _489 = heap_tex2d(_414).Load(int3(uint2(_448, _450), 0u));
    precise float _491 = _489.y;
    uint _492 = asuint(_491);
    precise float _498 = ((asuint(_446) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _446);
    uint _499 = asuint(_498);
    precise float _501 = 0.5f + float(_474);
    precise float _509 = (((_499 | _454) & 2147483647u) == 0u) ? asfloat(_499 & _454) : max(_498, _453);
    uint _511 = asuint(_509);
    precise float _517 = (((_511 | _458) & 2147483647u) == 0u) ? asfloat(_511 & _458) : max(_509, _457);
    uint _518 = asuint(_517);
    precise float _519 = 0.5f + float(_487);
    precise float _520 = _152.y * _501;
    precise float _527 = (((_518 | _462) & 2147483647u) == 0u) ? asfloat(_518 & _462) : max(_517, _461);
    uint _529 = asuint(_527);
    precise float _535 = (((_529 | _466) & 2147483647u) == 0u) ? asfloat(_529 & _466) : max(_527, _465);
    uint _536 = asuint(_535);
    precise float _537 = _152.x * _519;
    precise float _538 = asfloat(heap_bab(_203).Load<uint>(((_261) >> 2u) * 4 + 0)) * _520;
    precise float _539 = asfloat(heap_bab(_203).Load<uint>(((_252) >> 2u) * 4 + 0)) * _537;
    uint _540 = uint(_538);
    precise float _541 = mad(_537, 2.0f, -1.0f);
    uint _544 = uint(_539);
    uint _545 = _540 >> 4u;
    precise float _575 = (((_536 | _482) & 2147483647u) == 0u) ? asfloat(_536 & _482) : max(_535, _481);
    uint _577 = asuint(_575);
    precise float _583 = (((_577 | _478) & 2147483647u) == 0u) ? asfloat(_577 & _478) : max(_575, _477);
    uint _584 = asuint(_583);
    precise float _585 = mad(_520, -2.0f, 1.0f);
    precise float _594 = (((_584 | _486) & 2147483647u) == 0u) ? asfloat(_584 & _486) : max(_583, _485);
    uint _596 = asuint(_594);
    bool _608 = _421 == ((((_596 | _492) & 2147483647u) == 0u) ? asfloat(_596 & _492) : max(_594, _491));
    precise float _609 = mad(asfloat(heap_bab(_203).Load<uint>(((_315) >> 2u) * 4 + 0)), _541, mad(_585, asfloat(heap_bab(_203).Load<uint>(((_324) >> 2u) * 4 + 0)), asfloat(heap_bab(_203).Load<uint>(((_333) >> 2u) * 4 + 0))));
    precise float _610 = mad(asfloat(heap_bab(_203).Load<uint>(((_342) >> 2u) * 4 + 0)), _541, mad(_585, asfloat(heap_bab(_203).Load<uint>(((_351) >> 2u) * 4 + 0)), asfloat(heap_bab(_203).Load<uint>(((_360) >> 2u) * 4 + 0))));
    precise float _611 = mad(asfloat(heap_bab(_203).Load<uint>(((_215) >> 2u) * 4 + 0)), _541, mad(_585, asfloat(heap_bab(_203).Load<uint>(((_224) >> 2u) * 4 + 0)), asfloat(heap_bab(_203).Load<uint>(((_233) >> 2u) * 4 + 0))));
    uint _692;
    if (0u != (heap_tex2du(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2272u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).Load(int3(uint2((_371 < _544) ? _371 : _544, (_374 < _545) ? _374 : _545), 0u)).x & (1u << ((15u & _540) & 31u))))
    {
        precise float4 _631 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 128u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).GatherRed(samp0, float2(_537, _520));
        precise float _632 = _631.x;
        precise float _634 = _631.y;
        precise float _636 = _631.z;
        precise float _638 = _631.w;
        uint _641 = asuint(_632) | asuint(_634);
        precise float _645 = ((_641 & 2147483647u) == 0u) ? asfloat(_641) : min(_632, _634);
        uint _648 = asuint(_645) | asuint(_636);
        precise float _652 = ((_648 & 2147483647u) == 0u) ? asfloat(_648) : min(_645, _636);
        uint _655 = asuint(_652) | asuint(_638);
        precise float _659 = ((_655 & 2147483647u) == 0u) ? asfloat(_655) : min(_652, _638);
        uint _11836;
        if (0.0f < _659)
        {
            uint _661 = 8u + _214;
            precise float _668 = asfloat(heap_bab(_203).Load<uint>(((_661) >> 2u) * 4 + 0));
            uint _669 = 12u + _214;
            precise float _678 = asfloat(heap_bab(_203).Load<uint>(((_669) >> 2u) * 4 + 0)) + 1.0f;
            precise float _679 = _678 - _659;
            precise float _680 = 1.0f / _679;
            precise float _681 = _668 * _680;
            precise float _685 = ((_668 == 0.0f) || (_680 == 0.0f)) ? 0.0f : _681;
            _11836 = asuint(((asuint(_685) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _685));
        }
        else
        {
            _11836 = 0u;
        }
        _692 = _11836;
    }
    else
    {
        _692 = 0u;
    }
    precise float _693 = _610 * _610;
    precise float _695 = mad(_611, _611, mad(_609, _609, _693));
    precise float _696 = 4.0f * _695;
    precise float _699 = (_695 == 0.0f) ? 0.0f : _696;
    uint _710 = asuint(asfloat(table_lists.Load<uint>((((((_112 + 640u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
    bool _712 = (_710 >> 31u) != 0u;
    uint _715 = _712 ? (_710 << 4u) : 0u;
    uint _716 = min((_712 ? HEAP_VIEW_SLOT : _710), NULL_SLOT);
    uint _721 = ((_715 + 192u)) >> 2u;
    precise float3 _732 = asfloat(heap_bab(_716).Load<uint3>(_721 * 4 + 0));
    precise float _733 = _732.x;
    precise float _734 = _732.y;
    precise float _735 = _732.z;
    uint _745 = asuint(asfloat(table_lists.Load<uint>((((((_113 + 256u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
    bool _747 = (_745 >> 31u) != 0u;
    uint _750 = min((_747 ? HEAP_VIEW_SLOT : _745), NULL_SLOT);
    uint _760 = _747 ? (_745 << 4u) : asuint(asfloat(view_shifts.Load<uint>((((min(_745, 2097151u) << 2u)) >> 2u) * 4 + 0)));
    uint _761 = 600u + _760;
    precise float _769 = asfloat(heap_bab(_750).Load<uint>(((_761) >> 2u) * 4 + 0));
    uint _770 = 604u + _760;
    precise float _778 = asfloat(heap_bab(_750).Load<uint>(((_770) >> 2u) * 4 + 0));
    uint _782 = ((_135 + 992u)) >> 2u;
    precise float3 _792 = asfloat(heap_bab(_136).Load<uint3>(_782 * 4 + 0));
    precise float _793 = _792.x;
    precise float _795 = _792.z;
    uint _799 = ((_135 + 2320u)) >> 2u;
    uint3 _row1 = heap_bab(_136).Load<uint3>((_799 + 1u) * 4 + 0);
    precise float4 _811 = asfloat(uint4(_800, _row1.x, _row1.y, _row1.z));
    uint _813 = asuint(_811.y);
    precise float _814 = _811.z;
    precise float _815 = _811.w;
    precise float _816 = 0.0f - _733;
    precise float _818 = (-0.0f) - _734;
    precise float _820 = _818 - _778;
    precise float _821 = (-0.0f) - _733;
    precise float _822 = _821 - _769;
    precise float _823 = (-0.0f) - _735;
    precise float _824 = _814 + _823;
    precise float _825 = _792.y + _814;
    uint _826 = WaveReadLaneFirst(asuint(_816));
    precise float _827 = _820 * _820;
    precise float _828 = _822 * _822;
    precise float _829 = _824 * _824;
    precise float _830 = _820 * _610;
    bool _832 = _610 == 0.0f;
    precise float _835 = _825 * _825;
    precise float _836 = 0.0f - _734;
    precise float _837 = _827 + _828;
    precise float _838 = 0.0f - _735;
    precise float _840 = _829 + _837;
    precise float _842 = mad(_824, _611, mad(_822, _609, ((_820 == 0.0f) || _832) ? 0.0f : _830)) * 2.0f;
    precise float _843 = _840 - _835;
    precise float _844 = _843 * _699;
    bool _846 = _699 == 0.0f;
    precise float _849 = (-0.0f) - (((_843 == 0.0f) || _846) ? 0.0f : _844);
    precise float _850 = mad(_842, _842, _849);
    bool _852 = !(0.0f == _695);
    bool _853 = (0.0f > _850) ? false : _852;
    precise float _856 = _853 ? sqrt(_850) : (-1.0f);
    precise float _857 = _695 + _695;
    precise float _859 = 1.0f / (_853 ? _857 : (-1.0f));
    precise float _860 = _853 ? _859 : _850;
    precise float _861 = (-0.0f) - _842;
    precise float _862 = _861 - _856;
    precise float _863 = _853 ? _862 : _820;
    precise float _864 = _856 - _842;
    precise float _865 = _853 ? _864 : (-1.0f);
    precise float _866 = _863 * _860;
    bool _868 = _860 == 0.0f;
    precise float _871 = _853 ? (((_863 == 0.0f) || _868) ? 0.0f : _866) : (-1.0f);
    uint _872 = asuint(_871);
    precise float _873 = _865 * _860;
    precise float _877 = _853 ? (((_865 == 0.0f) || _868) ? 0.0f : _873) : (-1.0f);
    uint _878 = asuint(_877);
    precise float _879 = 0.001000000047497451305389404296875f * _838;
    precise float _883 = asfloat(_826);
    precise float _884 = 0.001000000047497451305389404296875f * _883;
    precise float _887 = 0.001000000047497451305389404296875f * _836;
    uint _899 = asuint(asfloat(table_lists.Load<uint>((((((_113 + 3168u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
    bool _901 = (_899 >> 31u) != 0u;
    uint _904 = _901 ? (_899 << 4u) : 0u;
    uint _905 = min((_901 ? HEAP_VIEW_SLOT : _899), NULL_SLOT);
    uint _909 = ((_904 + 32u)) >> 2u;
    precise float4 _922 = asfloat(heap_bab(_905).Load<uint4>(_909 * 4 + 0));
    precise float _923 = _922.x;
    precise float _927 = ((_838 == 0.0f) ? 0.0f : _879) - _922.w;
    precise float _928 = ((_883 == 0.0f) ? 0.0f : _884) - _922.y;
    precise float _929 = ((_836 == 0.0f) ? 0.0f : _887) - _922.z;
    precise float _930 = _923 + _927;
    precise float _931 = _928 * _928;
    precise float _932 = _929 * _929;
    precise float _933 = _929 * _610;
    precise float _937 = _930 * _930;
    precise float _938 = _932 + _931;
    precise float _939 = _923 * _923;
    precise float _941 = _937 + _938;
    precise float _943 = mad(_930, _611, mad(_928, _609, ((_929 == 0.0f) || _832) ? 0.0f : _933)) * 2.0f;
    precise float _944 = _941 - _939;
    precise float _945 = _944 * _699;
    precise float _949 = (-0.0f) - (((_944 == 0.0f) || _846) ? 0.0f : _945);
    precise float _950 = mad(_943, _943, _949);
    bool _952 = (0.0f > _950) ? false : _852;
    precise float _954 = _952 ? sqrt(_950) : (-1000.0f);
    precise float _957 = 1.0f / (_952 ? _857 : (-1000.0f));
    precise float _958 = _952 ? _957 : (-1000.0f);
    precise float _959 = (-0.0f) - _943;
    precise float _960 = _959 - _954;
    precise float _961 = _952 ? _960 : _950;
    precise float _962 = _954 - _943;
    precise float _963 = _952 ? _962 : (-1000.0f);
    precise float _964 = _963 * _958;
    bool _966 = _958 == 0.0f;
    precise float _970 = _961 * _958;
    precise float _975 = 1000.0f * (_952 ? (((_963 == 0.0f) || _966) ? 0.0f : _964) : (-1000.0f));
    precise float _977 = _952 ? _975 : (-1000.0f);
    uint _978 = asuint(_977);
    precise float _979 = 1000.0f * (_952 ? (((_961 == 0.0f) || _966) ? 0.0f : _970) : _943);
    precise float _980 = _952 ? _979 : (-1000.0f);
    uint _981 = asuint(_980);
    bool _985 = (0.0f < _977) ? (!(0.0f < _980)) : true;
    uint _1015;
    uint _1016;
    if (_985)
    {
        _1015 = _978;
        _1016 = _981;
    }
    else
    {
        uint _987 = 56u + _214;
        bool _996 = asfloat(heap_bab(_203).Load<uint>(((_987) >> 2u) * 4 + 0)) < _421;
        uint _998 = _422 | _981;
        precise float _1002 = ((_998 & 2147483647u) == 0u) ? asfloat(_998) : min(_421, _980);
        uint _1005 = asuint(_1002) | _978;
        _1015 = asuint(_996 ? (((_1005 & 2147483647u) == 0u) ? asfloat(_1005) : min(_1002, _977)) : _977);
        _1016 = (!_996) ? 1u : (_996 ? 0u : _981);
    }
    bool _1018 = 0u != (_985 ? 1u : _1016);
    precise float _1027 = _1018 ? ((((_872 | _878) & 2147483647u) == 0u) ? asfloat(_872 & _878) : max(_871, _877)) : asfloat(_1015);
    uint _1028 = asuint(_1027);
    uint _1032 = _422 | _1028;
    uint _1042 = _1018 ? (((0.0f < _871) ? _1018 : ((0.0f < _877) && _1018)) ? asuint(_1018 ? (((_1032 & 2147483647u) == 0u) ? asfloat(_1032) : min(_421, _1027)) : _877) : 0u) : _1028;
    uint _1071 = asuint(asfloat(table_lists.Load<uint>((((((_113 + 3200u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
    bool _1073 = (_1071 >> 31u) != 0u;
    uint _1076 = _1073 ? (_1071 << 4u) : 0u;
    uint _1077 = min((_1073 ? HEAP_VIEW_SLOT : _1071), NULL_SLOT);
    uint _1080 = (_1076) >> 2u;
    uint2 _row2 = heap_bab(_1077).Load<uint2>((_1080 + 2u) * 4 + 0);
    precise float4 _1088 = asfloat(uint4(_800, _800, _row2.x, _row2.y));
    precise float _1089 = _1088.z;
    precise float _1090 = _1088.w;
    uint _1101 = ((_135 + 2048u)) >> 2u;
    uint3 _row3 = heap_bab(_136).Load<uint3>((_1101 + 1u) * 4 + 0);
    precise float4 _1112 = asfloat(uint4(_800, _row3.x, _row3.y, _row3.z));
    precise float _1113 = _1112.y;
    precise float _1114 = _1112.z;
    precise float _1116 = _1112.w;
    precise float _1117 = _1089 * _537;
    bool _1119 = _537 == 0.0f;
    precise float _1122 = _1090 * _520;
    bool _1124 = _520 == 0.0f;
    uint _1129 = asuint(_1114) | _1042;
    precise float _1133 = ((_1129 & 2147483647u) == 0u) ? asfloat(_1129) : min(_1114, asfloat(_1042));
    uint _1134 = asuint(_1133);
    uint _1135 = uint(((_1089 == 0.0f) || _1119) ? 0.0f : _1117);
    uint _1136 = uint(((_1090 == 0.0f) || _1124) ? 0.0f : _1122);
    precise float4 _1150 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 192u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).Load(int3(uint2(_1135, _1136), 0u));
    precise float _1152 = _1150.x;
    uint _1153 = WaveReadLaneFirst(uint(int(asfloat(heap_bab(_136).Load<uint>((((_135 + 1200u)) >> 2u) * 4 + 0)))));
    uint _1165 = ((uint((uint64_t(_1153) | (uint64_t(uint(int(_1153) >> int(31u))) << 32ull)) << 2ull) + 19796u) - 19796u) >> 2u;
    precise float _1174 = float(int(_75[(_1165 > 74u) ? 74u : _1165]));
    uint _1177 = (_173 >> 9u) & 1u;
    precise float _1179 = 0.25f * _1174;
    precise float _1183 = ((_1174 == 0.0f) ? 0.0f : _1179) + heap_tex2darr(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2400u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).Load(int4(uint3(63u & _487, 63u & _474, 0u), 0u)).x;
    precise float _1184 = frac(_1183);
    precise float _1186 = (_1184 >= 1.0f) ? 0.999999940395355224609375f : _1184;
    uint _1207;
    uint _1208;
    if ((_173 & 512u) == 0u)
    {
        _1207 = 4294967295u;
        _1208 = _1177;
    }
    else
    {
        uint _1203 = asuint(heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 256u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).Load(int3(uint2(_402, _401), 0u)).x);
        _1207 = _1203;
        _1208 = _1177 & uint(4294967295u != _1203);
    }
    precise float _1209 = asfloat(_692);
    bool _1210 = _1209 <= _1133;
    uint _1214 = ((_135 + 1040u)) >> 2u;
    uint2 _row4 = heap_bab(_136).Load<uint2>((_1214 + 2u) * 4 + 0);
    precise float4 _1222 = asfloat(uint4(_800, _800, _row4.x, _row4.y));
    precise float _1223 = _1222.z;
    precise float _1224 = _1222.w;
    bool _1225 = _1223 < 1.0f;
    uint _10349;
    uint _10350;
    uint _10351;
    uint _10352;
    uint _10353;
    uint _10354;
    uint _10355;
    uint _10356;
    uint _10357;
    uint _10358;
    uint _10359;
    uint _10360;
    uint _10361;
    uint _10362;
    uint _10363;
    uint _10364;
    uint _10365;
    uint _10366;
    uint _10367;
    uint _10368;
    uint _10369;
    uint _10370;
    uint _10371;
    uint _10372;
    uint _10373;
    bool _11598;
    if (_1225 ? (!_1210) : true)
    {
        _10349 = 0u;
        _10350 = 0u;
        _10351 = 0u;
        _10352 = 0u;
        _10353 = 0u;
        _10354 = 0u;
        _10355 = 0u;
        _10356 = 0u;
        _10357 = 0u;
        _10358 = 0u;
        _10359 = _692;
        _10360 = 0u;
        _10361 = 0u;
        _10362 = 0u;
        _10363 = 0u;
        _10364 = 1065353216u;
        _10365 = 1065353216u;
        _10366 = 1065353216u;
        _10367 = 0u;
        _10368 = 1065353216u;
        _10369 = 1065353216u;
        _10370 = 1065353216u;
        _10371 = _692;
        _10372 = 0u;
        _10373 = 0u;
        _11598 = true;
    }
    else
    {
        precise float _1228 = rsqrt(_695);
        precise float _1229 = _1228 * _610;
        bool _1230 = _1228 == 0.0f;
        precise float _1232 = (_1230 || _832) ? 0.0f : _1229;
        precise float _1233 = _1228 * _609;
        precise float _1236 = (_1230 || (_609 == 0.0f)) ? 0.0f : _1233;
        precise float _1237 = _1228 * _611;
        precise float _1240 = (_1230 || (_611 == 0.0f)) ? 0.0f : _1237;
        uint _1244 = ((_135 + 1168u)) >> 2u;
        precise float3 _1254 = asfloat(heap_bab(_136).Load<uint3>(_1244 * 4 + 0));
        precise float _1255 = _1254.x;
        precise float _1256 = _1254.y;
        precise float _1257 = _1254.z;
        uint _1261 = ((_135 + 2016u)) >> 2u;
        precise float4 _1274 = asfloat(heap_bab(_136).Load<uint4>(_1261 * 4 + 0));
        precise float _1275 = _1274.x;
        precise float _1276 = _1274.y;
        precise float _1277 = _1274.z;
        precise float _1278 = _1274.w;
        precise float4 _1292 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1728u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).Load(int3(uint2(_1135, _1136), 0u));
        precise float _1294 = _1292.y;
        uint _1299 = ((_135 + 2560u)) >> 2u;
        precise float4 _1312 = asfloat(heap_bab(_136).Load<uint4>(_1299 * 4 + 0));
        precise float _1313 = _1312.x;
        precise float _1314 = _1312.y;
        precise float _1315 = _1312.z;
        precise float _1316 = _1312.w;
        uint _1320 = ((_135 + 1136u)) >> 2u;
        precise float2 _1327 = asfloat(heap_bab(_136).Load<uint2>(_1320 * 4 + 0));
        uint _1335 = ((_135 + 2848u)) >> 2u;
        precise float2 _1342 = asfloat(heap_bab(_136).Load<uint2>(_1335 * 4 + 0));
        precise float _1343 = _1342.x;
        precise float _1344 = _1342.y;
        uint _1348 = ((_135 + 2448u)) >> 2u;
        precise float3 _1358 = asfloat(heap_bab(_136).Load<uint3>(_1348 * 4 + 0));
        precise float _1359 = _1358.x;
        precise float _1360 = _1358.y;
        precise float _1361 = _1358.z;
        precise float4 _1370 = asfloat(uint4(_800, _800, _800, heap_bab(_905).Load<uint>(((((_904 + 96u)) >> 2u) + 3u) * 4 + 0)));
        precise float _1371 = _1370.w;
        precise float _1372 = _1256 * _1232;
        bool _1373 = _1256 == 0.0f;
        bool _1374 = _1232 == 0.0f;
        precise float _1377 = 3.9102900028228759765625f + _1278;
        precise float _1379 = (-1.6715400218963623046875f) + _1278;
        precise float _1381 = 5.528250217437744140625f + _1278;
        precise float _1383 = (-0.641583025455474853515625f) + _1278;
        precise float _1386 = 1.0f / _1377;
        precise float _1387 = _1313 * _1313;
        precise float _1388 = mad(_1257, _1240, mad(_1255, _1236, (_1373 || _1374) ? 0.0f : _1372));
        precise float _1390 = 1.0f / _1379;
        precise float _1391 = _1371 * _1371;
        precise float _1392 = 1.0f - _1387;
        precise float _1393 = 1.0f + _1387;
        precise float _1394 = min(_1388, -1.0f);
        precise float _1402 = ((asuint(_1388) & 2147483647u) > 2139095040u) ? min(_1394, 1.0f) : max(_1394, min(max(_1388, -1.0f), 1.0f));
        precise float _1403 = 3.183724880218505859375f * _1386;
        precise float _1407 = 1.0f / _1381;
        precise float _1408 = 2.0f + _1391;
        precise float _1409 = 1.0f - _1391;
        precise float _1410 = abs(_1402);
        precise float _1414 = 1.0f - _1410;
        precise float _1417 = (-0.618820965290069580078125f) - ((_1386 == 0.0f) ? 0.0f : _1403);
        precise float _1421 = sqrt(_1414);
        precise float _1422 = (-0.1429086029529571533203125f) * _1390;
        bool _1426 = _1225 && _1210;
        bool _1427 = (0.0f < _1402) && _1426;
        precise float _1431 = 11.96409702301025390625f * _1407;
        precise float _1435 = mad(_1410, mad(_1410, mad(_1410, -0.0187292993068695068359375f, 0.074261002242565155029296875f), -0.212114393711090087890625f), 1.570728778839111328125f);
        precise float _1437 = exp2(_1417);
        precise float _1438 = _1402 + _1402;
        precise float _1439 = 0.119366206228733062744140625f * _1409;
        precise float _1442 = (_1409 == 0.0f) ? 0.0f : _1439;
        precise float _1443 = 5.229610919952392578125f - ((_1407 == 0.0f) ? 0.0f : _1431);
        precise float _1445 = 1.0f + _1391;
        precise float _1446 = _1421 * _1435;
        uint _1447 = asuint(_1446);
        precise float _1448 = (-0.0f) - _1421;
        uint _1451 = asuint(mad(_1448, _1435, 3.1415927410125732421875f));
        precise float _1452 = exp2((_1390 == 0.0f) ? 0.0f : _1422);
        precise float _1453 = (-0.0f) - _1438;
        precise float _1456 = _1437 * _1437;
        precise float _1459 = 1.0f / _1383;
        uint _1462 = ((_1076 + 16u)) >> 2u;
        precise float2 _1469 = asfloat(heap_bab(_1077).Load<uint2>(_1462 * 4 + 0));
        precise float _1470 = _1469.x;
        precise float _1471 = _1469.y;
        precise float _1473 = 1.0f + _1456;
        precise float _1474 = asfloat(((!(_1410 >= 0.0f)) && _1426) ? _1451 : _1447);
        precise float _1475 = 2.86478900909423828125f * _1474;
        precise float _1480 = _1452 * _1452;
        precise float _1481 = 1.0f / _1408;
        precise float _1482 = mad(_1402, _1402, 1.0f);
        uint _1494 = min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1088u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT);
        precise float4 _1500 = heap_tex2d(_1494).SampleLevel(samp0, float2(asfloat(_1427 ? 1054867456u : 1058013184u), clamp((_1474 == 0.0f) ? 0.0f : _1475, 0.0f, 1.0f)), 0.0f);
        precise float _1502 = _1500.x;
        precise float _1503 = _1500.y;
        precise float _1504 = _1500.z;
        precise float _1505 = 1.0f + _1480;
        precise float _1506 = 0.86429691314697265625f * _1459;
        precise float _1510 = log2(mad(_1313, _1453, _1393));
        precise float _1511 = 0.0596831031143665313720703125f * _1482;
        bool _1513 = _1482 == 0.0f;
        precise float _1514 = _1513 ? 0.0f : _1511;
        precise float _1517 = _1442 * _1481;
        precise float _1521 = ((_1442 == 0.0f) || (_1481 == 0.0f)) ? 0.0f : _1517;
        precise float _1522 = log2(mad(_1453, _1437, _1473));
        precise float _1523 = _1456 + _1456;
        precise float _1524 = (-0.96067333221435546875f) - ((_1459 == 0.0f) ? 0.0f : _1506);
        precise float _1526 = _1402 * _1402;
        precise float _1527 = _1521 * _1482;
        precise float _1530 = ((_1521 == 0.0f) || _1513) ? 0.0f : _1527;
        precise float _1531 = exp2(_1443);
        precise float _1532 = 1.5f * _1510;
        precise float _1536 = 1.0f + _1523;
        precise float _1537 = 1.0f - _1456;
        precise float _1539 = log2(mad(_1453, _1452, _1505));
        precise float _1540 = 1.5f * _1522;
        precise float _1543 = 0.079577468335628509521484375f * _1537;
        precise float _1546 = (_1537 == 0.0f) ? 0.0f : _1543;
        precise float _1550 = 0.3333333432674407958984375f * _1531;
        precise float _1553 = (_1531 == 0.0f) ? 0.0f : _1550;
        precise float _1554 = mad(_1526, _1531, 1.0f);
        precise float _1556 = (-0.52359879016876220703125f) + asfloat(((!((-0.0f) >= _1402)) && _1426) ? _1451 : _1447);
        precise float _1558 = log2(mad(_1371, _1453, _1445));
        precise float _1559 = _1536 * _1553;
        precise float _1564 = 1.5f * _1539;
        precise float _1568 = 1.0f - _1480;
        precise float _1569 = 1.0f + (((_1536 == 0.0f) || (_1553 == 0.0f)) ? 0.0f : _1559);
        precise float _1571 = 1.5f * _1558;
        precise float _1574 = 0.079577468335628509521484375f * _1568;
        precise float _1576 = (_1568 == 0.0f) ? 0.0f : _1574;
        precise float _1578 = 1.0f / exp2((_1510 == 0.0f) ? 0.0f : _1532);
        precise float _1579 = 1.0f / exp2((_1522 == 0.0f) ? 0.0f : _1540);
        precise float _1581 = _1392 * _1578;
        precise float _1585 = ((_1392 == 0.0f) || (_1578 == 0.0f)) ? 0.0f : _1581;
        precise float _1586 = 1.0f / exp2((_1539 == 0.0f) ? 0.0f : _1564);
        precise float _1587 = 1.0f / _1569;
        precise float _1588 = _1546 * _1579;
        precise float _1592 = ((_1546 == 0.0f) || (_1579 == 0.0f)) ? 0.0f : _1588;
        precise float _1593 = 1.0f / exp2((_1558 == 0.0f) ? 0.0f : _1571);
        precise float _1594 = _1592 * _1554;
        precise float _1599 = _1576 * _1586;
        precise float _1603 = ((_1576 == 0.0f) || (_1586 == 0.0f)) ? 0.0f : _1599;
        precise float _1604 = 0.079577468335628509521484375f * _1585;
        precise float _1606 = (_1585 == 0.0f) ? 0.0f : _1604;
        precise float _1607 = (-0.0f) - _1603;
        precise float _1609 = _1314 * _1606;
        precise float _1613 = ((_1314 == 0.0f) || (_1606 == 0.0f)) ? 0.0f : _1609;
        precise float _1614 = 1.90985929965972900390625f * _1556;
        precise float _1618 = clamp((_1556 == 0.0f) ? 0.0f : _1614, 0.0f, 1.0f);
        precise float _1619 = mad(exp2(_1524), mad(((_1592 == 0.0f) || (_1554 == 0.0f)) ? 0.0f : _1594, _1587, _1607), _1603);
        precise float _1620 = min(_1294, _250);
        precise float _1634 = (((((asuint(_1294) & 2147483647u) > 2139095040u) || ((asuint(_250) & 2147483647u) > 2139095040u)) || ((asuint(_1471) & 2147483647u) > 2139095040u)) ? min(_1620, _1471) : max(_1620, min(max(_1294, _250), _1471))) - _1470;
        precise float _1635 = _1530 * _1593;
        precise float _1639 = ((_1530 == 0.0f) || (_1593 == 0.0f)) ? 0.0f : _1635;
        precise float _1640 = 1.0f / _1634;
        precise float _1641 = asfloat(_1427 ? asuint(_1327.x) : asuint(_1327.y));
        precise float _1642 = _1641 * _1502;
        bool _1643 = _1641 == 0.0f;
        precise float _1646 = (_1643 || (_1502 == 0.0f)) ? 0.0f : _1642;
        precise float _1647 = _1641 * _1503;
        precise float _1650 = (_1643 || (_1503 == 0.0f)) ? 0.0f : _1647;
        precise float _1651 = _1641 * _1504;
        precise float _1654 = (_1643 || (_1504 == 0.0f)) ? 0.0f : _1651;
        uint _1658;
        uint _1660;
        uint _1662;
        uint _1664;
        uint _1666;
        uint _1668;
        uint _1670;
        uint _1672;
        uint _1674;
        uint _1676;
        uint _1678;
        uint _1680;
        uint _1682;
        uint _1684;
        uint _1695;
        uint _1697;
        uint _1699;
        uint _1713;
        uint _1686;
        uint _1688;
        uint _1690;
        uint _1692;
        uint _1702;
        uint _1704;
        uint _1706;
        uint _1708;
        uint _1710;
        uint _1715;
        bool _11600;
        uint _11620;
        uint _11622;
        uint _11624;
        uint _11626;
        uint _11628;
        uint _11630;
        uint _11632;
        uint _11634;
        uint _11636;
        uint _11638;
        uint _11640;
        uint _11642;
        uint _11644;
        uint _11646;
        uint _11648;
        uint _11650;
        uint _11652;
        uint _11654;
        uint _11656;
        uint _11658;
        uint _11660;
        uint _11662;
        uint _11664;
        uint _1655 = 0u;
        uint _1657 = 0u;
        uint _1659 = 0u;
        uint _1661 = 0u;
        uint _1663 = 0u;
        uint _1665 = 0u;
        uint _1667 = 0u;
        uint _1669 = _692;
        uint _1671 = 0u;
        uint _1673 = 0u;
        uint _1675 = 0u;
        uint _1677 = 0u;
        uint _1679 = 0u;
        uint _1681 = 0u;
        uint _1683 = _692;
        uint _1685 = 0u;
        uint _1687 = 0u;
        uint _1689 = 0u;
        uint _1691 = 0u;
        uint _1693 = 1065353216u;
        uint _1696 = 1065353216u;
        uint _1698 = 1065353216u;
        uint _1700 = 0u;
        uint _1701 = 0u;
        uint _1703 = 1065353216u;
        uint _1705 = 1065353216u;
        uint _1707 = 1065353216u;
        uint _1709 = _813;
        uint _1711 = 1036831949u;
        uint _1714 = 0u;
        precise float _1716;
        precise float _1737;
        uint _1738;
        precise float _1739;
        precise float _1746;
        precise float _1747;
        precise float _1748;
        precise float _1749;
        bool _1751;
        precise float _1752;
        uint _1753;
        bool _1755;
        precise float _1756;
        uint _1757;
        precise float _1759;
        uint _1760;
        precise float _1768;
        precise float _1770;
        bool _1775;
        precise float _1778;
        bool _1779;
        for (;;)
        {
            _1716 = asfloat(_1669);
            precise float _1717 = _1133 - _1716;
            uint _1718 = asuint(_1717);
            precise float _1719 = 0.0500000007450580596923828125f + _923;
            precise float _1729 = (((1008981770u | _1718) & 2147483647u) == 0u) ? asfloat(1008981770u & _1718) : max(0.00999999977648258209228515625f, _1717);
            uint _1733 = _1711 | asuint(_1729);
            _1737 = ((_1733 & 2147483647u) == 0u) ? asfloat(_1733) : min(asfloat(_1711), _1729);
            _1738 = asuint(_1737);
            _1739 = mad(_1737, _1186, _1716);
            uint _1742 = asuint(_1739) | _1134;
            _1746 = ((_1742 & 2147483647u) == 0u) ? asfloat(_1742) : min(_1739, _1133);
            _1747 = mad(_1746, _610, _836);
            _1748 = mad(_1746, _609, _883);
            _1749 = mad(_1746, _611, _838);
            precise float _1750 = 0.001000000047497451305389404296875f * _1747;
            _1751 = _1747 == 0.0f;
            _1752 = _1751 ? 0.0f : _1750;
            _1753 = asuint(_1752);
            precise float _1754 = 0.001000000047497451305389404296875f * _1748;
            _1755 = _1748 == 0.0f;
            _1756 = _1755 ? 0.0f : _1754;
            _1757 = asuint(_1756);
            precise float _1758 = _814 + _1749;
            _1759 = mad(0.001000000047497451305389404296875f, _1749, _923);
            _1760 = asuint(_1759);
            precise float _1761 = _1747 - _778;
            precise float _1762 = _1748 - _769;
            precise float _1763 = _1761 * _1761;
            precise float _1765 = _1752 * _1752;
            _1768 = sqrt(mad(_1758, _1758, mad(_1762, _1762, _1763)));
            _1770 = sqrt(mad(_1759, _1759, mad(_1756, _1756, _1765)));
            precise float _1771 = _1768 - _814;
            precise float _1772 = _1771 - _793;
            precise float _1773 = _1772 * _795;
            _1775 = _795 == 0.0f;
            _1778 = clamp(((_1772 == 0.0f) || _1775) ? 0.0f : _1773, 0.0f, 1.0f);
            _1779 = _1719 >= _1770;
            uint _1833;
            uint _1834;
            uint _1835;
            if (_1779)
            {
                precise float _1780 = _1770 - _923;
                precise float _1782 = 1.0f / _1770;
                precise float _1783 = _1752 * _1782;
                bool _1785 = _1782 == 0.0f;
                precise float _1787 = ((_1752 == 0.0f) || _1785) ? 0.0f : _1783;
                precise float _1795 = asfloat(heap_bab(_905).Load<uint>((((_904 + 80u)) >> 2u) * 4 + 0)) - _923;
                precise float _1797 = min(_1780, 0.0500000007450580596923828125f);
                precise float _1808 = _1756 * _1782;
                precise float _1811 = ((_1756 == 0.0f) || _1785) ? 0.0f : _1808;
                precise float _1812 = _1759 * _1782;
                precise float _1815 = ((_1759 == 0.0f) || _1785) ? 0.0f : _1812;
                precise float _1816 = _923 + ((((asuint(_1780) & 2147483647u) > 2139095040u) || ((asuint(_1795) & 2147483647u) > 2139095040u)) ? min(_1797, _1795) : max(_1797, min(max(_1780, 0.0500000007450580596923828125f), _1795)));
                precise float _1817 = _1816 * _1811;
                bool _1818 = _1816 == 0.0f;
                precise float _1823 = _1816 * _1787;
                precise float _1828 = _1816 * _1815;
                _1833 = asuint((_1818 || (_1815 == 0.0f)) ? 0.0f : _1828);
                _1834 = asuint((_1818 || (_1811 == 0.0f)) ? 0.0f : _1817);
                _1835 = asuint((_1818 || (_1787 == 0.0f)) ? 0.0f : _1823);
            }
            else
            {
                _1833 = _1760;
                _1834 = _1757;
                _1835 = _1753;
            }
            precise float _1836 = _1116 * _1746;
            bool _1838 = _1746 == 0.0f;
            precise float _1841 = sqrt(((_1116 == 0.0f) || _1838) ? 0.0f : _1836);
            precise float _1842 = asfloat(_1835);
            precise float _1843 = _1256 * _1842;
            precise float _1847 = asfloat(_1834);
            precise float4 _1866 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2784u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp1, float3(_537, _520, _1841), 0.0f);
            precise float _1868 = _1866.x;
            precise float _1869 = _1866.y;
            precise float _1870 = _1866.z;
            precise float4 _1885 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1280u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp1, float3(_537, _520, _1841), 0.0f);
            precise float _1887 = _1885.x;
            precise float _1888 = _1885.y;
            precise float _1889 = _1885.z;
            precise float _1890 = asfloat(_1833);
            precise float _1891 = mad(_1257, _1890, mad(_1255, _1847, (_1373 || (_1842 == 0.0f)) ? 0.0f : _1843));
            precise float4 _1905 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2560u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp1, float3(_537, _520, _1841), 0.0f);
            precise float _1907 = _1905.x;
            precise float _1908 = _1905.y;
            precise float _1909 = _1905.z;
            precise float4 _1924 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2944u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp1, float3(_537, _520, _1841), 0.0f);
            precise float _1926 = _1924.x;
            precise float _1927 = _1924.y;
            precise float _1928 = _1924.z;
            precise float4 _1943 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2656u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp1, float3(_537, _520, _1841), 0.0f);
            precise float _1948 = (-0.0f) - _1891;
            precise float _1949 = mad(_1948, _1256, _1842);
            precise float _1950 = mad(_1948, _1255, _1847);
            precise float _1951 = mad(_1948, _1257, _1890);
            precise float _1953 = _1949 * _1949;
            precise float _1956 = 1.0f - _923;
            uint _1960 = ((_904 + 176u)) >> 2u;
            uint3 _row5 = heap_bab(_905).Load<uint3>((_1960 + 1u) * 4 + 0);
            precise float4 _1971 = asfloat(uint4(_800, _row5.x, _row5.y, _row5.z));
            precise float _1973 = _1971.z;
            precise float _1974 = _1971.w;
            uint _1977 = ((_904 + 192u)) >> 2u;
            precise float2 _1984 = asfloat(heap_bab(_905).Load<uint2>(_1977 * 4 + 0));
            precise float _1985 = _1984.x;
            uint _1989 = ((_904 + 224u)) >> 2u;
            precise float3 _1999 = asfloat(heap_bab(_905).Load<uint3>(_1989 * 4 + 0));
            precise float _2000 = _1999.x;
            uint _2004 = (0.0f < _1891) ? 1065353216u : 0u;
            precise float _2005 = _1956 + sqrt(mad(_1951, _1951, mad(_1950, _1950, _1953)));
            precise float _2006 = clamp(_2005, 0.0f, 1.0f);
            uint _2007 = asuint(_2006);
            precise float _2015 = (((_2004 | _2007) & 2147483647u) == 0u) ? asfloat(_2004 & _2007) : max(asfloat(_2004), _2006);
            precise float _2016 = _2000 * _1746;
            precise float _2020 = clamp(((_2000 == 0.0f) || _1838) ? 0.0f : _2016, 0.0f, 1.0f);
            precise float _2021 = _1973 - _2020;
            precise float _2022 = _1974 * _2021;
            precise float _2026 = ((_1974 == 0.0f) || (_2021 == 0.0f)) ? 0.0f : _2022;
            precise float _2027 = _1868 * _1514;
            bool _2029 = _1514 == 0.0f;
            precise float _2032 = _1869 * _1514;
            precise float _2036 = _1870 * _1514;
            precise float _2040 = _1887 * _1639;
            bool _2042 = _1639 == 0.0f;
            precise float _2045 = _1888 * _1639;
            precise float _2049 = _1889 * _1639;
            bool _2053 = _1973 > _2020;
            precise float _2054 = _2026 + _2020;
            precise float _2056 = _1973 * _2020;
            precise float _2061 = _2053 ? (((_1973 == 0.0f) || (_2020 == 0.0f)) ? 0.0f : _2056) : _2020;
            precise float _2062 = 1.0f / (_2053 ? _2054 : _2026);
            precise float _2063 = _2053 ? _2062 : _2026;
            precise float _2064 = _2061 * _2063;
            precise float _2069 = _2053 ? (((_2061 == 0.0f) || (_2063 == 0.0f)) ? 0.0f : _2064) : _2020;
            bool _2070 = !_2053;
            precise float _2071 = 1.00000095367431640625f - _2069;
            precise float _2075 = 1.0f - _1973;
            precise float _2076 = _2070 ? _2075 : _1887;
            precise float _2077 = (-1.0f) + _2069;
            precise float _2078 = _2070 ? _2077 : _2069;
            precise float _2079 = (_2070 ? _2071 : asfloat(_1714)) - _2063;
            precise float _2081 = _2076 * _2078;
            precise float _2087 = 1.0f / (_2070 ? _2079 : _2063);
            precise float _2090 = _2070 ? mad(_2070 ? (((_2076 == 0.0f) || (_2078 == 0.0f)) ? 0.0f : _2081) : _2069, _2070 ? _2087 : _2063, 1.0f) : _2069;
            precise float _2092 = (((_1887 == 0.0f) || _2042) ? 0.0f : _2040) + (((_1868 == 0.0f) || _2029) ? 0.0f : _2027);
            precise float _2093 = (((_1889 == 0.0f) || _2042) ? 0.0f : _2049) + (((_1870 == 0.0f) || _2029) ? 0.0f : _2036);
            precise float _2094 = (((_1888 == 0.0f) || _2042) ? 0.0f : _2045) + (((_1869 == 0.0f) || _2029) ? 0.0f : _2032);
            precise float _2100 = _1971.y + (-1.0f);
            precise float _2103 = mad(_2092, _2015, _1943.x);
            precise float _2104 = mad(_2094, _2015, _1943.y);
            precise float _2105 = mad(_2093, _2015, _1943.z);
            precise float _2106 = mad(_2100, clamp(((asuint(_2090) & 2147483647u) == 0u) ? _2090 : max(_2090, _2090), 0.0f, 1.0f), 1.0f);
            precise float _2109 = 9.9999997473787516355514526367188e-05f * _2106;
            precise float _2112 = (_2106 == 0.0f) ? 0.0f : _2109;
            uint _2117 = ((_135 + 2592u)) >> 2u;
            precise float4 _2130 = asfloat(heap_bab(_136).Load<uint4>(_2117 * 4 + 0));
            precise float _2131 = _2130.x;
            precise float _2132 = _2130.y;
            precise float _2133 = _2130.z;
            precise float _2134 = _2130.w;
            uint _2138 = ((_135 + 1152u)) >> 2u;
            precise float2 _2145 = asfloat(heap_bab(_136).Load<uint2>(_2138 * 4 + 0));
            precise float _2146 = _2145.x;
            precise float _2148 = _1984.y - _1985;
            precise float _2149 = _2131 * _2103;
            precise float _2153 = ((_2131 == 0.0f) || (_2103 == 0.0f)) ? 0.0f : _2149;
            precise float _2154 = _2132 * _2104;
            precise float _2158 = ((_2132 == 0.0f) || (_2104 == 0.0f)) ? 0.0f : _2154;
            precise float _2159 = _2133 * _2105;
            precise float _2163 = ((_2133 == 0.0f) || (_2105 == 0.0f)) ? 0.0f : _2159;
            precise float _2164 = mad(_2148, clamp(mad(_1768, _1999.y, _1999.z), 0.0f, 1.0f), _1985);
            precise float _2165 = _2112 * _2164;
            precise float _2169 = ((_2112 == 0.0f) || (_2164 == 0.0f)) ? 0.0f : _2165;
            precise float _2170 = _2169 * _1907;
            bool _2171 = _2169 == 0.0f;
            precise float _2174 = (_2171 || (_1907 == 0.0f)) ? 0.0f : _2170;
            uint _2175 = asuint(_2174);
            precise float _2176 = _2169 * _1908;
            precise float _2179 = (_2171 || (_1908 == 0.0f)) ? 0.0f : _2176;
            uint _2180 = asuint(_2179);
            precise float _2181 = _2169 * _1909;
            precise float _2184 = (_2171 || (_1909 == 0.0f)) ? 0.0f : _2181;
            uint _2185 = asuint(_2184);
            precise float _2186 = _2169 * _1926;
            precise float _2189 = (_2171 || (_1926 == 0.0f)) ? 0.0f : _2186;
            precise float _2191 = _2169 * _1927;
            precise float _2194 = (_2171 || (_1927 == 0.0f)) ? 0.0f : _2191;
            precise float _2196 = _2169 * _1928;
            precise float _2199 = (_2171 || (_1928 == 0.0f)) ? 0.0f : _2196;
            precise float _2201 = _2163 * _2169;
            precise float _2204 = ((_2163 == 0.0f) || _2171) ? 0.0f : _2201;
            precise float _2211 = (((_2175 | _2180) & 2147483647u) == 0u) ? asfloat(_2175 & _2180) : max(_2174, _2179);
            uint _2213 = asuint(_2211);
            precise float _2219 = (((_2213 | _2185) & 2147483647u) == 0u) ? asfloat(_2213 & _2185) : max(_2211, _2184);
            precise float _2221 = _2153 * _2169;
            precise float _2224 = ((_2153 == 0.0f) || _2171) ? 0.0f : _2221;
            precise float _2225 = _2158 * _2169;
            precise float _2228 = ((_2158 == 0.0f) || _2171) ? 0.0f : _2225;
            precise float _2229 = _2146 * _2219;
            uint _3498;
            uint _3499;
            uint _3500;
            uint _3501;
            uint _3502;
            uint _3503;
            uint _3504;
            uint _3505;
            uint _3506;
            uint _3507;
            uint _3508;
            uint _3509;
            uint _3510;
            uint _3511;
            uint _3512;
            if ((_1343 > _1778) ? (!(0.0f < _1778)) : true)
            {
                _3498 = asuint(_2194);
                _3499 = asuint(_2189);
                _3500 = asuint(_2199);
                _3501 = 0u;
                _3502 = 0u;
                _3503 = 0u;
                _3504 = 0u;
                _3505 = 0u;
                _3506 = 0u;
                _3507 = 0u;
                _3508 = asuint(_2219);
                _3509 = 0u;
                _3510 = 0u;
                _3511 = 0u;
                _3512 = 0u;
            }
            else
            {
                precise float _2242 = asfloat(heap_bab(_136).Load<uint>((((_135 + 1008u)) >> 2u) * 4 + 0));
                precise float4 _2260 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 832u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp2, float3(mad(_2242, _1748, 0.5f), mad(_2242, _1747, 0.5f), _1778), 0.0f);
                precise float _2262 = _2260.x;
                precise float _2263 = _2260.y;
                precise float _2264 = _2260.z;
                precise float _2265 = _2260.w;
                bool _2266 = 0.0f < _2263;
                bool _2267 = 0.0f < _2262;
                bool _2268 = 0.0f < _2264;
                bool _2269 = 0.0f < _2265;
                uint _3331;
                if (_2269 ? false : (_2268 ? false : (_2267 ? false : (!_2266))))
                {
                    _3331 = 0u;
                }
                else
                {
                    precise float _2274 = _734 + _1747;
                    precise float _2275 = _733 + _1748;
                    precise float _2276 = _735 + _1749;
                    precise float _2277 = _2274 * _2274;
                    uint _2283 = ((_135 + 2624u)) >> 2u;
                    precise float3 _2293 = asfloat(heap_bab(_136).Load<uint3>(_2283 * 4 + 0));
                    precise float _2296 = _2293.z;
                    precise float _2297 = sqrt(mad(_2276, _2276, mad(_2275, _2275, _2277)));
                    precise float _2298 = 32.0f * _1778;
                    precise float _2302 = clamp((_1778 == 0.0f) ? 0.0f : _2298, 0.0f, 1.0f);
                    precise float _2303 = _2302 * _2262;
                    bool _2304 = _2302 == 0.0f;
                    precise float _2307 = (_2304 || (_2262 == 0.0f)) ? 0.0f : _2303;
                    precise float _2308 = _2302 * _2263;
                    precise float _2311 = (_2304 || (_2263 == 0.0f)) ? 0.0f : _2308;
                    precise float _2312 = _2302 * _2264;
                    precise float _2315 = (_2304 || (_2264 == 0.0f)) ? 0.0f : _2312;
                    precise float _2316 = _2302 * _2265;
                    precise float _2319 = (_2304 || (_2265 == 0.0f)) ? 0.0f : _2316;
                    precise float _2321 = clamp(mad(_2297, _2293.x, _2293.y), 0.0f, 1.0f);
                    bool _2322 = 0.0f < _2321;
                    uint _2403;
                    uint _2404;
                    if (_2322 ? false : true)
                    {
                        _2403 = 0u;
                        _2404 = 0u;
                    }
                    else
                    {
                        precise float _2327 = _2315 + _2319;
                        precise float4 _2343 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 768u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp3, float3(mad(_2296, _1748, _1275), mad(_2296, _1747, _1276), mad(_2296, _1749, _1277)), 0.0f);
                        precise float _2347 = _2307 + _2311;
                        precise float _2348 = _2347 + _2327;
                        precise float _2349 = 1.0f / _2348;
                        uint _2353 = ((_135 + 2608u)) >> 2u;
                        precise float4 _2366 = asfloat(heap_bab(_136).Load<uint4>(_2353 * 4 + 0));
                        precise float _2368 = _2366.y;
                        precise float _2371 = _2368 * _2311;
                        precise float _2378 = mad(_2366.z, _2315, mad(_2366.w, _2319, mad(_2366.x, _2307, ((_2368 == 0.0f) || (_2311 == 0.0f)) ? 0.0f : _2371)));
                        precise float _2379 = _2378 * _2349;
                        precise float _2383 = ((_2378 == 0.0f) || (_2349 == 0.0f)) ? 0.0f : _2379;
                        precise float _2384 = _2383 * _2321;
                        precise float _2388 = ((_2383 == 0.0f) || (_2321 == 0.0f)) ? 0.0f : _2384;
                        precise float _2389 = (-0.5f) + _2343.x;
                        precise float _2391 = (-0.5f) + _2343.y;
                        precise float _2392 = _2389 * _2388;
                        bool _2394 = _2388 == 0.0f;
                        precise float _2398 = _2391 * _2388;
                        _2403 = asuint(((_2391 == 0.0f) || _2394) ? 0.0f : _2398);
                        _2404 = asuint(((_2389 == 0.0f) || _2394) ? 0.0f : _2392);
                    }
                    bool _2408 = _2322 ? false : (_2269 || (_2268 || (_2267 || _2266)));
                    precise float _2411 = asfloat(_2408 ? 0u : _2404);
                    precise float _2412 = _2411 + _1749;
                    precise float _2414 = asfloat(_2408 ? 0u : _2403) + _1747;
                    precise float _2415 = _2411 + _1748;
                    uint _2419 = ((_135 + 1968u)) >> 2u;
                    precise float3 _2429 = asfloat(heap_bab(_136).Load<uint3>(_2419 * 4 + 0));
                    uint _2436 = ((_135 + 1984u)) >> 2u;
                    precise float3 _2446 = asfloat(heap_bab(_136).Load<uint3>(_2436 * 4 + 0));
                    precise float _2450 = _171.x;
                    precise float _2451 = _171.y;
                    precise float _2452 = _171.z;
                    uint _2468 = min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 768u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT);
                    precise float4 _2473 = heap_tex3d(_2468).SampleLevel(samp4, float3(mad(_2451, _2415, _2446.x), mad(_2451, _2414, _2446.y), mad(_2451, _2412, _2446.z)), 0.0f);
                    precise float4 _2477 = heap_tex3d(_2468).SampleLevel(samp4, float3(mad(_2450, _2415, _2429.x), mad(_2450, _2414, _2429.y), mad(_2450, _2412, _2429.z)), 0.0f);
                    uint _2511;
                    uint _2512;
                    if ((_2297 < abs(_1113)) ? false : true)
                    {
                        _2511 = 1056964608u;
                        _2512 = 1056964608u;
                    }
                    else
                    {
                        uint _2487 = ((_135 + 2000u)) >> 2u;
                        precise float3 _2497 = asfloat(heap_bab(_136).Load<uint3>(_2487 * 4 + 0));
                        precise float4 _2505 = heap_tex3d(_2468).SampleLevel(samp4, float3(mad(_2452, _2415, _2497.x), mad(_2452, _2414, _2497.y), mad(_2452, _2412, _2497.z)), 0.0f);
                        _2511 = asuint(_2505.x);
                        _2512 = asuint(_2505.y);
                    }
                    precise float _2513 = mad(_2477.x, 2.0f, -1.0f);
                    precise float _2514 = mad(_2473.x, 2.0f, -1.0f);
                    precise float _2516 = mad(asfloat(_2511), 2.0f, -1.0f);
                    precise float _2517 = mad(_2477.y, 2.0f, -1.0f);
                    precise float _2518 = mad(_2473.y, 2.0f, -1.0f);
                    precise float _2520 = mad(asfloat(_2512), 2.0f, -1.0f);
                    uint _2721;
                    if ((0.0f < _2307) ? false : true)
                    {
                        _2721 = 0u;
                    }
                    else
                    {
                        uint _2526 = ((_135 + 2384u)) >> 2u;
                        precise float4 _2539 = asfloat(heap_bab(_136).Load<uint4>(_2526 * 4 + 0));
                        precise float _2542 = _2539.z;
                        uint _2547 = ((_135 + 2976u)) >> 2u;
                        precise float4 _2560 = asfloat(heap_bab(_136).Load<uint4>(_2547 * 4 + 0));
                        precise float _2561 = _2560.x;
                        precise float _2562 = _2560.y;
                        precise float _2563 = _2560.z;
                        precise float _2564 = _2560.w;
                        uint _2568 = ((_135 + 2992u)) >> 2u;
                        precise float4 _2581 = asfloat(heap_bab(_136).Load<uint4>(_2568 * 4 + 0));
                        uint _2589 = ((_135 + 3008u)) >> 2u;
                        uint4 _row6 = heap_bab(_136).Load<uint4>((_2589 + 0u) * 4 + 0);
                        precise float4 _2599 = asfloat(uint4(_row6.x, _800, _row6.z, _row6.w));
                        precise float _2600 = _2599.x;
                        uint _2606 = ((_135 + 3024u)) >> 2u;
                        precise float4 _2619 = asfloat(heap_bab(_136).Load<uint4>(_2606 * 4 + 0));
                        precise float _2620 = _2619.x;
                        precise float _2621 = _2619.y;
                        precise float _2622 = _2619.z;
                        precise float _2623 = _2619.w;
                        uint _2627 = ((_135 + 3040u)) >> 2u;
                        precise float4 _2640 = asfloat(heap_bab(_136).Load<uint4>(_2627 * 4 + 0));
                        precise float _2645 = _2539.w - _2542;
                        precise float _2646 = _2621 * _2514;
                        precise float _2651 = _2581.y - _2562;
                        precise float _2653 = clamp(mad(_1778, _2599.w, _2599.z), 0.0f, 1.0f);
                        precise float _2654 = _2581.x - _2561;
                        precise float _2655 = _2620 * _2513;
                        precise float _2660 = mad(_2640.y, _2518, ((_2621 == 0.0f) || (_2514 == 0.0f)) ? 0.0f : _2646);
                        precise float _2661 = _2622 * _2516;
                        precise float _2666 = mad(_2651, _2653, _2562);
                        precise float _2667 = _2581.z - _2563;
                        precise float _2670 = _2640.w - _2623;
                        precise float _2671 = _2660 * _2666;
                        precise float _2677 = _2581.w - _2564;
                        precise float _2681 = _2600 * _2307;
                        precise float _2686 = clamp(((_2600 == 0.0f) || (_2307 == 0.0f)) ? 0.0f : _2681, 0.0f, 1.0f);
                        precise float _2687 = mad(_2677, _2653, _2564);
                        precise float _2689 = _2687 * _2686;
                        precise float _2693 = ((_2687 == 0.0f) || (_2686 == 0.0f)) ? 0.0f : _2689;
                        precise float _2694 = mad(_2670, _2307, _2623) + mad(mad(_2640.z, _2520, ((_2622 == 0.0f) || (_2516 == 0.0f)) ? 0.0f : _2661), mad(_2667, _2653, _2563), mad(mad(_2640.x, _2517, ((_2620 == 0.0f) || (_2513 == 0.0f)) ? 0.0f : _2655), mad(_2654, _2653, _2561), ((_2660 == 0.0f) || (_2666 == 0.0f)) ? 0.0f : _2671));
                        precise float _2695 = _2693 * _2694;
                        precise float _2699 = ((_2693 == 0.0f) || (_2694 == 0.0f)) ? 0.0f : _2695;
                        precise float _2704 = ((asuint(_2699) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _2699);
                        precise float _2705 = _2307 - _2704;
                        precise float _2709 = mad(_2645, clamp(mad(abs(_2705), _2539.y, _2539.x), 0.0f, 1.0f), _2542);
                        precise float _2710 = _2709 * _2704;
                        precise float _2714 = ((_2709 == 0.0f) || (_2704 == 0.0f)) ? 0.0f : _2710;
                        _2721 = asuint(((asuint(_2714) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _2714));
                    }
                    uint _2925;
                    if ((0.0f < _2311) ? false : true)
                    {
                        _2925 = _2721;
                    }
                    else
                    {
                        uint _2726 = ((_135 + 2384u)) >> 2u;
                        precise float4 _2739 = asfloat(heap_bab(_136).Load<uint4>(_2726 * 4 + 0));
                        precise float _2742 = _2739.z;
                        uint _2747 = ((_135 + 3088u)) >> 2u;
                        precise float4 _2760 = asfloat(heap_bab(_136).Load<uint4>(_2747 * 4 + 0));
                        precise float _2761 = _2760.x;
                        precise float _2762 = _2760.y;
                        precise float _2763 = _2760.z;
                        precise float _2764 = _2760.w;
                        uint _2768 = ((_135 + 3104u)) >> 2u;
                        precise float4 _2781 = asfloat(heap_bab(_136).Load<uint4>(_2768 * 4 + 0));
                        uint _2789 = ((_135 + 3120u)) >> 2u;
                        uint4 _row7 = heap_bab(_136).Load<uint4>((_2789 + 0u) * 4 + 0);
                        precise float4 _2799 = asfloat(uint4(_row7.x, _800, _row7.z, _row7.w));
                        precise float _2800 = _2799.x;
                        uint _2806 = ((_135 + 3136u)) >> 2u;
                        precise float4 _2819 = asfloat(heap_bab(_136).Load<uint4>(_2806 * 4 + 0));
                        precise float _2820 = _2819.x;
                        precise float _2821 = _2819.y;
                        precise float _2822 = _2819.z;
                        precise float _2823 = _2819.w;
                        uint _2827 = ((_135 + 3152u)) >> 2u;
                        precise float4 _2840 = asfloat(heap_bab(_136).Load<uint4>(_2827 * 4 + 0));
                        precise float _2845 = _2739.w - _2742;
                        precise float _2846 = _2821 * _2514;
                        precise float _2851 = _2781.y - _2762;
                        precise float _2853 = clamp(mad(_1778, _2799.w, _2799.z), 0.0f, 1.0f);
                        precise float _2854 = _2781.x - _2761;
                        precise float _2855 = _2820 * _2513;
                        precise float _2860 = mad(_2840.y, _2518, ((_2821 == 0.0f) || (_2514 == 0.0f)) ? 0.0f : _2846);
                        precise float _2861 = _2822 * _2516;
                        precise float _2866 = mad(_2851, _2853, _2762);
                        precise float _2867 = _2781.z - _2763;
                        precise float _2870 = _2840.w - _2823;
                        precise float _2871 = _2860 * _2866;
                        precise float _2877 = _2781.w - _2764;
                        precise float _2881 = _2800 * _2311;
                        precise float _2886 = clamp(((_2800 == 0.0f) || (_2311 == 0.0f)) ? 0.0f : _2881, 0.0f, 1.0f);
                        precise float _2887 = mad(_2877, _2853, _2764);
                        precise float _2889 = _2887 * _2886;
                        precise float _2893 = ((_2887 == 0.0f) || (_2886 == 0.0f)) ? 0.0f : _2889;
                        precise float _2894 = mad(_2870, _2311, _2823) + mad(mad(_2840.z, _2520, ((_2822 == 0.0f) || (_2516 == 0.0f)) ? 0.0f : _2861), mad(_2867, _2853, _2763), mad(mad(_2840.x, _2517, ((_2820 == 0.0f) || (_2513 == 0.0f)) ? 0.0f : _2855), mad(_2854, _2853, _2761), ((_2860 == 0.0f) || (_2866 == 0.0f)) ? 0.0f : _2871));
                        precise float _2895 = _2893 * _2894;
                        precise float _2899 = ((_2893 == 0.0f) || (_2894 == 0.0f)) ? 0.0f : _2895;
                        precise float _2904 = ((asuint(_2899) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _2899);
                        precise float _2905 = _2311 - _2904;
                        precise float _2909 = mad(_2845, clamp(mad(abs(_2905), _2739.y, _2739.x), 0.0f, 1.0f), _2742);
                        precise float _2910 = _2909 * _2904;
                        precise float _2914 = ((_2909 == 0.0f) || (_2904 == 0.0f)) ? 0.0f : _2910;
                        uint _2915 = asuint(_2914);
                        _2925 = asuint((((_2721 | _2915) & 2147483647u) == 0u) ? asfloat(_2721 & _2915) : max(asfloat(_2721), _2914));
                    }
                    uint _3127;
                    if ((0.0f < _2315) ? false : true)
                    {
                        _3127 = _2925;
                    }
                    else
                    {
                        uint _2930 = ((_135 + 2384u)) >> 2u;
                        precise float4 _2943 = asfloat(heap_bab(_136).Load<uint4>(_2930 * 4 + 0));
                        precise float _2946 = _2943.z;
                        uint _2950 = ((_135 + 3200u)) >> 2u;
                        precise float4 _2963 = asfloat(heap_bab(_136).Load<uint4>(_2950 * 4 + 0));
                        precise float _2964 = _2963.x;
                        precise float _2965 = _2963.y;
                        precise float _2966 = _2963.z;
                        precise float _2967 = _2963.w;
                        uint _2971 = ((_135 + 3216u)) >> 2u;
                        precise float4 _2984 = asfloat(heap_bab(_136).Load<uint4>(_2971 * 4 + 0));
                        uint _2991 = ((_135 + 3232u)) >> 2u;
                        uint4 _row8 = heap_bab(_136).Load<uint4>((_2991 + 0u) * 4 + 0);
                        precise float4 _3001 = asfloat(uint4(_row8.x, _800, _row8.z, _row8.w));
                        precise float _3002 = _3001.x;
                        uint _3008 = ((_135 + 3248u)) >> 2u;
                        precise float4 _3021 = asfloat(heap_bab(_136).Load<uint4>(_3008 * 4 + 0));
                        precise float _3022 = _3021.x;
                        precise float _3023 = _3021.y;
                        precise float _3024 = _3021.z;
                        precise float _3025 = _3021.w;
                        uint _3029 = ((_135 + 3264u)) >> 2u;
                        precise float4 _3042 = asfloat(heap_bab(_136).Load<uint4>(_3029 * 4 + 0));
                        precise float _3047 = _2943.w - _2946;
                        precise float _3048 = _3023 * _2514;
                        precise float _3053 = _2984.y - _2965;
                        precise float _3055 = clamp(mad(_1778, _3001.w, _3001.z), 0.0f, 1.0f);
                        precise float _3056 = _2984.x - _2964;
                        precise float _3057 = _3022 * _2513;
                        precise float _3062 = mad(_3042.y, _2518, ((_3023 == 0.0f) || (_2514 == 0.0f)) ? 0.0f : _3048);
                        precise float _3063 = _3024 * _2516;
                        precise float _3068 = mad(_3053, _3055, _2965);
                        precise float _3069 = _2984.z - _2966;
                        precise float _3072 = _3042.w - _3025;
                        precise float _3073 = _3062 * _3068;
                        precise float _3079 = _2984.w - _2967;
                        precise float _3083 = _3002 * _2315;
                        precise float _3088 = clamp(((_3002 == 0.0f) || (_2315 == 0.0f)) ? 0.0f : _3083, 0.0f, 1.0f);
                        precise float _3089 = mad(_3079, _3055, _2967);
                        precise float _3091 = _3089 * _3088;
                        precise float _3095 = ((_3089 == 0.0f) || (_3088 == 0.0f)) ? 0.0f : _3091;
                        precise float _3096 = mad(_3072, _2315, _3025) + mad(mad(_3042.z, _2520, ((_3024 == 0.0f) || (_2516 == 0.0f)) ? 0.0f : _3063), mad(_3069, _3055, _2966), mad(mad(_3042.x, _2517, ((_3022 == 0.0f) || (_2513 == 0.0f)) ? 0.0f : _3057), mad(_3056, _3055, _2964), ((_3062 == 0.0f) || (_3068 == 0.0f)) ? 0.0f : _3073));
                        precise float _3097 = _3095 * _3096;
                        precise float _3101 = ((_3095 == 0.0f) || (_3096 == 0.0f)) ? 0.0f : _3097;
                        precise float _3106 = ((asuint(_3101) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _3101);
                        precise float _3107 = _2315 - _3106;
                        precise float _3111 = mad(_3047, clamp(mad(abs(_3107), _2943.y, _2943.x), 0.0f, 1.0f), _2946);
                        precise float _3112 = _3111 * _3106;
                        precise float _3116 = ((_3111 == 0.0f) || (_3106 == 0.0f)) ? 0.0f : _3112;
                        uint _3117 = asuint(_3116);
                        _3127 = asuint((((_2925 | _3117) & 2147483647u) == 0u) ? asfloat(_2925 & _3117) : max(asfloat(_2925), _3116));
                    }
                    uint _11835;
                    if ((0.0f < _2319) ? false : true)
                    {
                        _11835 = _3127;
                    }
                    else
                    {
                        uint _3132 = ((_135 + 2384u)) >> 2u;
                        precise float4 _3145 = asfloat(heap_bab(_136).Load<uint4>(_3132 * 4 + 0));
                        precise float _3148 = _3145.z;
                        uint _3153 = ((_135 + 3312u)) >> 2u;
                        precise float4 _3166 = asfloat(heap_bab(_136).Load<uint4>(_3153 * 4 + 0));
                        precise float _3167 = _3166.x;
                        precise float _3168 = _3166.y;
                        precise float _3169 = _3166.z;
                        precise float _3170 = _3166.w;
                        uint _3174 = ((_135 + 3328u)) >> 2u;
                        precise float4 _3187 = asfloat(heap_bab(_136).Load<uint4>(_3174 * 4 + 0));
                        uint _3195 = ((_135 + 3344u)) >> 2u;
                        uint4 _row9 = heap_bab(_136).Load<uint4>((_3195 + 0u) * 4 + 0);
                        precise float4 _3205 = asfloat(uint4(_row9.x, _800, _row9.z, _row9.w));
                        precise float _3206 = _3205.x;
                        uint _3212 = ((_135 + 3360u)) >> 2u;
                        precise float4 _3225 = asfloat(heap_bab(_136).Load<uint4>(_3212 * 4 + 0));
                        precise float _3226 = _3225.x;
                        precise float _3227 = _3225.y;
                        precise float _3228 = _3225.z;
                        precise float _3229 = _3225.w;
                        uint _3233 = ((_135 + 3376u)) >> 2u;
                        precise float4 _3246 = asfloat(heap_bab(_136).Load<uint4>(_3233 * 4 + 0));
                        precise float _3251 = _3145.w - _3148;
                        precise float _3252 = _3227 * _2514;
                        precise float _3257 = _3187.y - _3168;
                        precise float _3259 = clamp(mad(_1778, _3205.w, _3205.z), 0.0f, 1.0f);
                        precise float _3260 = _3187.x - _3167;
                        precise float _3261 = _3226 * _2513;
                        precise float _3266 = mad(_3246.y, _2518, ((_3227 == 0.0f) || (_2514 == 0.0f)) ? 0.0f : _3252);
                        precise float _3267 = _3228 * _2516;
                        precise float _3272 = mad(_3257, _3259, _3168);
                        precise float _3273 = _3187.z - _3169;
                        precise float _3277 = _3266 * _3272;
                        precise float _3282 = _3187.w - _3170;
                        precise float _3283 = _3246.w - _3229;
                        precise float _3285 = _3206 * _2319;
                        precise float _3290 = clamp(((_3206 == 0.0f) || (_2319 == 0.0f)) ? 0.0f : _3285, 0.0f, 1.0f);
                        precise float _3292 = mad(_3282, _3259, _3170);
                        precise float _3295 = _3292 * _3290;
                        precise float _3299 = ((_3292 == 0.0f) || (_3290 == 0.0f)) ? 0.0f : _3295;
                        precise float _3300 = mad(_3283, _2319, _3229) + mad(mad(_3246.z, _2520, ((_3228 == 0.0f) || (_2516 == 0.0f)) ? 0.0f : _3267), mad(_3273, _3259, _3169), mad(mad(_3246.x, _2517, ((_3226 == 0.0f) || (_2513 == 0.0f)) ? 0.0f : _3261), mad(_3260, _3259, _3167), ((_3266 == 0.0f) || (_3272 == 0.0f)) ? 0.0f : _3277));
                        precise float _3301 = _3299 * _3300;
                        precise float _3305 = ((_3299 == 0.0f) || (_3300 == 0.0f)) ? 0.0f : _3301;
                        precise float _3310 = ((asuint(_3305) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _3305);
                        precise float _3311 = _2319 - _3310;
                        precise float _3315 = mad(_3251, clamp(mad(abs(_3311), _3145.y, _3145.x), 0.0f, 1.0f), _3148);
                        precise float _3316 = _3315 * _3310;
                        precise float _3320 = ((_3315 == 0.0f) || (_3310 == 0.0f)) ? 0.0f : _3316;
                        uint _3321 = asuint(_3320);
                        _11835 = asuint((((_3127 | _3321) & 2147483647u) == 0u) ? asfloat(_3127 & _3321) : max(asfloat(_3127), _3320));
                    }
                    _3331 = _11835;
                }
                precise float _3332 = asfloat(_3331);
                precise float _3337 = clamp(((_3331 & 2147483647u) == 0u) ? _3332 : max(_3332, _3332), 0.0f, 1.0f);
                uint _3342 = ((_135 + 656u)) >> 2u;
                precise float3 _3352 = asfloat(heap_bab(_136).Load<uint3>(_3342 * 4 + 0));
                precise float _3353 = _3352.x;
                precise float _3354 = _3352.y;
                precise float _3355 = _3352.z;
                uint _3359 = ((_135 + 848u)) >> 2u;
                precise float3 _3369 = asfloat(heap_bab(_136).Load<uint3>(_3359 * 4 + 0));
                precise float _3370 = _3369.x;
                precise float _3371 = _3369.y;
                precise float _3372 = _3369.z;
                uint _3376 = ((_135 + 944u)) >> 2u;
                precise float3 _3386 = asfloat(heap_bab(_136).Load<uint3>(_3376 * 4 + 0));
                precise float _3387 = _3386.x;
                precise float _3388 = _3386.y;
                precise float _3389 = _3386.z;
                uint _3393 = ((_135 + 1952u)) >> 2u;
                precise float3 _3403 = asfloat(heap_bab(_136).Load<uint3>(_3393 * 4 + 0));
                precise float _3407 = _3370 * _3337;
                bool _3409 = _3337 == 0.0f;
                precise float _3411 = ((_3370 == 0.0f) || _3409) ? 0.0f : _3407;
                uint _3412 = asuint(_3411);
                precise float _3413 = _3371 * _3337;
                precise float _3416 = ((_3371 == 0.0f) || _3409) ? 0.0f : _3413;
                uint _3417 = asuint(_3416);
                precise float _3418 = _3372 * _3337;
                precise float _3421 = ((_3372 == 0.0f) || _3409) ? 0.0f : _3418;
                uint _3422 = asuint(_3421);
                precise float _3435 = (((_3412 | _3417) & 2147483647u) == 0u) ? asfloat(_3412 & _3417) : max(_3411, _3416);
                uint _3437 = asuint(_3435);
                precise float _3443 = (((_3437 | _3422) & 2147483647u) == 0u) ? asfloat(_3437 & _3422) : max(_3435, _3421);
                precise float _3444 = _3388 * _3443;
                bool _3446 = _3443 == 0.0f;
                precise float _3448 = ((_3388 == 0.0f) || _3446) ? 0.0f : _3444;
                precise float _3449 = _3387 * _3443;
                precise float _3452 = ((_3387 == 0.0f) || _3446) ? 0.0f : _3449;
                precise float _3453 = _3389 * _3443;
                precise float _3456 = ((_3389 == 0.0f) || _3446) ? 0.0f : _3453;
                precise float _3457 = _3353 * _3443;
                precise float _3462 = _3354 * _3443;
                precise float _3467 = _3448 * _3448;
                precise float _3468 = _3355 * _3443;
                precise float _3473 = _3443 + _2219;
                precise float _3477 = sqrt(mad(_3456, _3456, mad(_3452, _3452, _3467)));
                precise float _3479 = (-0.0f) - _3403.x;
                precise float _3480 = _3477 * _3479;
                bool _3481 = _3477 == 0.0f;
                precise float _3486 = (-0.0f) - _3403.y;
                precise float _3487 = _3477 * _3486;
                precise float _3492 = (-0.0f) - _3403.z;
                precise float _3493 = _3477 * _3492;
                _3498 = asuint(mad(_3388, _3337, _2194));
                _3499 = asuint(mad(_3387, _3337, _2189));
                _3500 = asuint(mad(_3389, _3337, _2199));
                _3501 = asuint((_3481 || (_3492 == 0.0f)) ? 0.0f : _3493);
                _3502 = asuint(_3477);
                _3503 = asuint((_3481 || (_3486 == 0.0f)) ? 0.0f : _3487);
                _3504 = asuint((_3481 || (_3479 == 0.0f)) ? 0.0f : _3480);
                _3505 = _3422;
                _3506 = _3417;
                _3507 = _3412;
                _3508 = asuint(_3473);
                _3509 = asuint(((_3355 == 0.0f) || _3446) ? 0.0f : _3468);
                _3510 = asuint(((_3353 == 0.0f) || _3446) ? 0.0f : _3457);
                _3511 = asuint(((_3354 == 0.0f) || _3446) ? 0.0f : _3462);
                _3512 = asuint(_3337);
            }
            uint _3513 = 1756u + _294;
            uint _3845;
            uint _3846;
            uint _3847;
            uint _3848;
            uint _3849;
            uint _3850;
            uint _3851;
            uint _3852;
            uint _3853;
            uint _3854;
            uint _3855;
            uint _3856;
            uint _3857;
            if (asfloat(heap_bab(_284).Load<uint>(((_3513) >> 2u) * 4 + 0)) > _1749)
            {
                precise float4 _3530 = asfloat(uint4(_800, _800, _800, heap_bab(_136).Load<uint>(((((_135 + 1968u)) >> 2u) + 3u) * 4 + 0)));
                precise float _3531 = _3530.w;
                uint _3534 = ((_135 + 2624u)) >> 2u;
                precise float2 _3541 = asfloat(heap_bab(_136).Load<uint2>(_3534 * 4 + 0));
                precise float _3545 = clamp(mad(_1746, _3541.x, _3541.y), 0.0f, 1.0f);
                precise float _3546 = _3531 * _3545;
                precise float _3550 = ((_3531 == 0.0f) || (_3545 == 0.0f)) ? 0.0f : _3546;
                uint _3613;
                uint _3614;
                if (0.0f < _3550)
                {
                    uint _3555 = ((_135 + 2032u)) >> 2u;
                    precise float3 _3565 = asfloat(heap_bab(_136).Load<uint3>(_3555 * 4 + 0));
                    precise float3 _3577 = asfloat(uint3(_800, _800, heap_bab(_136).Load<uint>(((((_135 + 2640u)) >> 2u) + 2u) * 4 + 0)));
                    precise float _3578 = _3577.z;
                    precise float4 _3596 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 768u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp3, float3(mad(_3578, _1748, _3565.x), mad(_3578, _1747, _3565.y), mad(_3578, _1749, _3565.z)), 0.0f);
                    precise float _3600 = (-0.5f) + _3596.x;
                    precise float _3601 = (-0.5f) + _3596.y;
                    precise float _3602 = _3600 * _3550;
                    bool _3604 = _3550 == 0.0f;
                    precise float _3608 = _3601 * _3550;
                    _3613 = asuint(((_3600 == 0.0f) || _3604) ? 0.0f : _3602);
                    _3614 = asuint(((_3601 == 0.0f) || _3604) ? 0.0f : _3608);
                }
                else
                {
                    _3613 = 0u;
                    _3614 = 0u;
                }
                precise float _3615 = asfloat(_3613);
                precise float _3616 = _3615 + _1748;
                precise float _3618 = asfloat(_3614) + _1747;
                precise float _3619 = _3615 + _1749;
                uint _3623 = ((_135 + 528u)) >> 2u;
                precise float2 _3630 = asfloat(heap_bab(_136).Load<uint2>(_3623 * 4 + 0));
                uint _3636 = ((_135 + 544u)) >> 2u;
                precise float2 _3643 = asfloat(heap_bab(_136).Load<uint2>(_3636 * 4 + 0));
                uint _3663 = 56u + _214;
                precise float _3671 = 1.0f - _3643.y;
                precise float _3673 = 1.0000000116860974230803549289703e-07f + asfloat(uint4(_800, _800, _800, heap_bab(_136).Load<uint>(((((_135 + 2672u)) >> 2u) + 3u) * 4 + 0))).w;
                precise float _3675 = (-0.0f) - _3630.y;
                precise float _3677 = 1.0f / _3673;
                precise float4 _3693 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 800u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp5, float2(mad(_3630.x, _3616, _3643.x), mad(_3618, _3675, _3671)), 0.0f);
                precise float _3696 = _3693.y;
                precise float _3697 = _3693.z;
                precise float _3700 = _3696 - asfloat(heap_bab(_136).Load<uint>((((_135 + 2864u)) >> 2u) * 4 + 0));
                precise float _3701 = _3693.x - _3619;
                precise float _3703 = _3701 * _3677;
                precise float _3708 = clamp(((_3701 == 0.0f) || (_3677 == 0.0f)) ? 0.0f : _3703, 0.0f, 1.0f);
                uint _3711 = (_1749 < _3700) ? 0u : 1065353216u;
                precise float _3713 = _3708 * _3697;
                precise float _3717 = ((_3708 == 0.0f) || (_3697 == 0.0f)) ? 0.0f : _3713;
                uint _3718 = (asfloat(heap_bab(_203).Load<uint>(((_3663) >> 2u) * 4 + 0)) < _1716) ? (((_3619 < _3696) && (0.0f < _3696)) ? 1065353216u : 0u) : _1701;
                uint _11821;
                uint _11822;
                uint _11823;
                uint _11824;
                uint _11825;
                uint _11826;
                uint _11827;
                uint _11828;
                uint _11829;
                uint _11830;
                uint _11831;
                uint _11832;
                uint _11833;
                uint _11834;
                if (0.0f < _3717)
                {
                    uint _3723 = ((_135 + 624u)) >> 2u;
                    precise float3 _3733 = asfloat(heap_bab(_136).Load<uint3>(_3723 * 4 + 0));
                    uint _3740 = ((_135 + 720u)) >> 2u;
                    precise float2 _3747 = asfloat(heap_bab(_136).Load<uint2>(_3740 * 4 + 0));
                    precise float _3748 = _3747.x;
                    precise float _3749 = _3747.y;
                    uint _3753 = ((_135 + 816u)) >> 2u;
                    precise float3 _3763 = asfloat(heap_bab(_136).Load<uint3>(_3753 * 4 + 0));
                    precise float _3764 = _3763.x;
                    precise float _3765 = _3763.y;
                    precise float _3766 = _3763.z;
                    uint _3770 = ((_135 + 912u)) >> 2u;
                    precise float3 _3780 = asfloat(heap_bab(_136).Load<uint3>(_3770 * 4 + 0));
                    precise float _3784 = _3764 * _3717;
                    bool _3786 = _3717 == 0.0f;
                    precise float _3788 = ((_3764 == 0.0f) || _3786) ? 0.0f : _3784;
                    uint _3789 = asuint(_3788);
                    precise float _3790 = _3765 * _3717;
                    precise float _3793 = ((_3765 == 0.0f) || _3786) ? 0.0f : _3790;
                    uint _3794 = asuint(_3793);
                    precise float _3795 = _3766 * _3717;
                    precise float _3798 = ((_3766 == 0.0f) || _3786) ? 0.0f : _3795;
                    uint _3799 = asuint(_3798);
                    precise float _3815 = (((_3789 | _3794) & 2147483647u) == 0u) ? asfloat(_3789 & _3794) : max(_3788, _3793);
                    uint _3817 = asuint(_3815);
                    precise float _3823 = (((_3817 | _3799) & 2147483647u) == 0u) ? asfloat(_3817 & _3799) : max(_3815, _3798);
                    precise float _3834 = _3748 * _3823;
                    bool _3836 = _3823 == 0.0f;
                    precise float _3840 = _3749 * _3823;
                    _11821 = _3718;
                    _11822 = asuint(mad(_3780.y, _3717, asfloat(_3498)));
                    _11823 = asuint(mad(_3780.x, _3717, asfloat(_3499)));
                    _11824 = asuint(mad(_3780.z, _3717, asfloat(_3500)));
                    _11825 = _3799;
                    _11826 = _3711;
                    _11827 = _3794;
                    _11828 = _3789;
                    _11829 = asuint(_3823);
                    _11830 = asuint(mad(_3733.z, _3823, asfloat(_3509)));
                    _11831 = asuint(mad(_3733.x, _3823, asfloat(_3510)));
                    _11832 = asuint(mad(_3733.y, _3823, asfloat(_3511)));
                    _11833 = asuint(((_3749 == 0.0f) || _3836) ? 0.0f : _3840);
                    _11834 = asuint(((_3748 == 0.0f) || _3836) ? 0.0f : _3834);
                }
                else
                {
                    _11821 = _3718;
                    _11822 = _3498;
                    _11823 = _3499;
                    _11824 = _3500;
                    _11825 = 0u;
                    _11826 = _3711;
                    _11827 = 0u;
                    _11828 = 0u;
                    _11829 = 0u;
                    _11830 = _3509;
                    _11831 = _3510;
                    _11832 = _3511;
                    _11833 = 0u;
                    _11834 = 0u;
                }
                _1702 = _11821;
                _3845 = _11822;
                _3846 = _11823;
                _3847 = _11824;
                _3848 = _11825;
                _3849 = _11826;
                _3850 = _11827;
                _3851 = _11828;
                _3852 = _11829;
                _3853 = _11830;
                _3854 = _11831;
                _3855 = _11832;
                _3856 = _11833;
                _3857 = _11834;
            }
            else
            {
                _1702 = _1701;
                _3845 = _3498;
                _3846 = _3499;
                _3847 = _3500;
                _3848 = 0u;
                _3849 = 1065353216u;
                _3850 = 0u;
                _3851 = 0u;
                _3852 = 0u;
                _3853 = _3509;
                _3854 = _3510;
                _3855 = _3511;
                _3856 = 0u;
                _3857 = 0u;
            }
            precise float _3858 = asfloat(_3852);
            precise float _3860 = _3858 + asfloat(_3508);
            uint _3861 = asuint(_3860);
            precise float _3862 = _1746 - _1470;
            precise float _3863 = _734 + _1747;
            precise float _3864 = _733 + _1748;
            precise float _3865 = _3862 * _1640;
            precise float _3870 = clamp(((_3862 == 0.0f) || (_1640 == 0.0f)) ? 0.0f : _3865, 0.0f, 1.0f);
            precise float _3871 = _735 + _1749;
            uint _3873 = asuint(mad(_2145.y, _3858, ((_2146 == 0.0f) || (_2219 == 0.0f)) ? 0.0f : _2229));
            uint _3877 = ((_135 + 496u)) >> 2u;
            precise float4 _3890 = asfloat(heap_bab(_136).Load<uint4>(_3877 * 4 + 0));
            precise float _3895 = _3890.w;
            uint _3898 = ((_135 + 512u)) >> 2u;
            precise float4 _3911 = asfloat(heap_bab(_136).Load<uint4>(_3898 * 4 + 0));
            precise float _3912 = _3911.x;
            precise float _3913 = _3911.y;
            precise float _3914 = _3911.z;
            precise float _3915 = _3911.w;
            precise float _3916 = _3915 * _3858;
            uint _3921 = asuint(((_3915 == 0.0f) || (_3858 == 0.0f)) ? 0.0f : _3916);
            uint _4938;
            uint _4939;
            uint _4940;
            uint _4941;
            uint _4942;
            uint _4943;
            uint _4944;
            uint _4945;
            uint _4946;
            uint _4947;
            uint _4948;
            uint _4949;
            uint _4950;
            uint _4951;
            uint _4952;
            uint _4953;
            uint _4954;
            uint _4955;
            uint _4956;
            uint _4957;
            uint _4958;
            uint _4959;
            if (1.00000011920928955078125f > _3870)
            {
                precise float _3924 = 32.0f * _3870;
                uint _3927 = uint((_3870 == 0.0f) ? 0.0f : _3924);
                uint _3930 = (_3927 << 2u) + (_3927 << 1u);
                uint _3942 = min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1856u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT);
                uint _3949 = WaveActiveBitOr(heap_tex3du(_3942).Load(int4(uint3(_1135, _1136, 5u + _3930), 0u)).x);
                uint _11778;
                uint _11780;
                uint _11782;
                uint _11784;
                uint _11786;
                uint _11788;
                uint _11790;
                uint _11792;
                uint _11794;
                uint _11796;
                uint _11798;
                uint _11800;
                uint _11802;
                uint _11804;
                uint _11806;
                uint _11808;
                uint _11810;
                uint _11812;
                uint _11814;
                uint _11816;
                uint _11818;
                uint _11820;
                if (_3949 == 0u)
                {
                    _11778 = _3845;
                    _11780 = _3846;
                    _11782 = _3847;
                    _11784 = _2185;
                    _11786 = _2180;
                    _11788 = _2175;
                    _11790 = _3505;
                    _11792 = _3506;
                    _11794 = _3507;
                    _11796 = _3848;
                    _11798 = _3850;
                    _11800 = _3851;
                    _11802 = _3873;
                    _11804 = _3853;
                    _11806 = _3854;
                    _11808 = _3855;
                    _11810 = _3856;
                    _11812 = _3857;
                    _11814 = _3921;
                    _11816 = 0u;
                    _11818 = _3861;
                    _11820 = _3861;
                }
                else
                {
                    uint _3951 = firstbithigh(_3949);
                    uint _3955 = firstbitlow(_3949);
                    uint _3956 = 31u - ((_3951 == 4294967295u) ? 4294967295u : (31u - _3951));
                    uint _11777;
                    uint _11779;
                    uint _11781;
                    uint _11783;
                    uint _11785;
                    uint _11787;
                    uint _11789;
                    uint _11791;
                    uint _11793;
                    uint _11795;
                    uint _11797;
                    uint _11799;
                    uint _11801;
                    uint _11803;
                    uint _11805;
                    uint _11807;
                    uint _11809;
                    uint _11811;
                    uint _11813;
                    uint _11815;
                    uint _11817;
                    uint _11819;
                    if (_3955 > _3956)
                    {
                        _11777 = _3845;
                        _11779 = _3846;
                        _11781 = _3847;
                        _11783 = _2185;
                        _11785 = _2180;
                        _11787 = _2175;
                        _11789 = _3505;
                        _11791 = _3506;
                        _11793 = _3507;
                        _11795 = _3848;
                        _11797 = _3850;
                        _11799 = _3851;
                        _11801 = _3873;
                        _11803 = _3853;
                        _11805 = _3854;
                        _11807 = _3855;
                        _11809 = _3856;
                        _11811 = _3857;
                        _11813 = _3921;
                        _11815 = 0u;
                        _11817 = _3861;
                        _11819 = _3861;
                    }
                    else
                    {
                        uint _4005;
                        uint _3961;
                        uint _3963;
                        uint _3965;
                        uint _3967;
                        uint _3969;
                        uint _3971;
                        uint _3973;
                        uint _3975;
                        uint _3977;
                        uint _3979;
                        uint _3981;
                        uint _3983;
                        uint _3985;
                        uint _3987;
                        uint _3989;
                        uint _3991;
                        uint _3993;
                        uint _3995;
                        uint _3997;
                        uint _3999;
                        uint _4001;
                        uint _4003;
                        bool _11604;
                        uint _11666;
                        uint _11668;
                        uint _11670;
                        uint _11672;
                        uint _11674;
                        uint _11676;
                        uint _11678;
                        uint _11680;
                        uint _11682;
                        uint _11684;
                        uint _11686;
                        uint _11688;
                        uint _11690;
                        uint _11692;
                        uint _11694;
                        uint _11696;
                        uint _11698;
                        uint _11700;
                        uint _11702;
                        uint _11704;
                        uint _11706;
                        uint _11708;
                        uint _3958 = 0u;
                        uint _3960 = _3845;
                        uint _3962 = _3846;
                        uint _3964 = _3847;
                        uint _3966 = _2185;
                        uint _3968 = _2180;
                        uint _3970 = _2175;
                        uint _3972 = _3505;
                        uint _3974 = _3506;
                        uint _3976 = _3507;
                        uint _3978 = _3848;
                        uint _3980 = _3850;
                        uint _3982 = _3851;
                        uint _3984 = _3873;
                        uint _3986 = _3853;
                        uint _3988 = _3854;
                        uint _3990 = _3855;
                        uint _3992 = _3856;
                        uint _3994 = _3857;
                        uint _3996 = _3921;
                        uint _3998 = 0u;
                        uint _4000 = _3861;
                        uint _4002 = _3861;
                        uint _4004 = _3955;
                        uint _4006;
                        uint _4011;
                        bool _4012;
                        for (;;)
                        {
                            _4006 = WaveReadLaneFirst(_4004);
                            _4011 = WaveActiveBitOr(heap_tex3du(_3942).Load(int4(uint3(_1135, _1136, _4006 + _3930), 0u)).x);
                            _4012 = _4011 == 0u;
                            if (_4012)
                            {
                                _3961 = _3960;
                                _3963 = _3962;
                                _3965 = _3964;
                                _3967 = _3966;
                                _3969 = _3968;
                                _3971 = _3970;
                                _3973 = _3972;
                                _3975 = _3974;
                                _3977 = _3976;
                                _3979 = _3978;
                                _3981 = _3980;
                                _3983 = _3982;
                                _3985 = _3984;
                                _3987 = _3986;
                                _3989 = _3988;
                                _3991 = _3990;
                                _3993 = _3992;
                                _3995 = _3994;
                                _3997 = _3996;
                                _3999 = _3998;
                                _4001 = _4000;
                                _4003 = _4002;
                            }
                            else
                            {
                                uint _4016;
                                uint _4018;
                                uint _4020;
                                uint _4034;
                                uint _4036;
                                uint _4038;
                                uint _4040;
                                uint _4044;
                                uint _4046;
                                uint _4048;
                                uint _4050;
                                uint _4052;
                                uint _4054;
                                uint _4056;
                                uint _4058;
                                uint _4060;
                                uint _4022;
                                uint _4024;
                                uint _4026;
                                uint _4028;
                                uint _4030;
                                uint _4032;
                                uint _4042;
                                bool _11603;
                                bool _11838;
                                uint _4013 = 0u;
                                uint _4015 = _3960;
                                uint _4017 = _3962;
                                uint _4019 = _3964;
                                uint _4021 = _3966;
                                uint _4023 = _3968;
                                uint _4025 = _3970;
                                uint _4027 = _3972;
                                uint _4029 = _3974;
                                uint _4031 = _3976;
                                uint _4033 = _3978;
                                uint _4035 = _3980;
                                uint _4037 = _3982;
                                uint _4039 = _3984;
                                uint _4041 = _3986;
                                uint _4043 = _3988;
                                uint _4045 = _3990;
                                uint _4047 = _3992;
                                uint _4049 = _3994;
                                uint _4051 = _3996;
                                uint _4053 = _3998;
                                uint _4055 = _4000;
                                uint _4057 = _4002;
                                uint _4059 = _4011;
                                uint _4061;
                                uint _4067;
                                uint _4075;
                                precise float _4090;
                                precise float _4091;
                                precise float _4092;
                                precise float _4095;
                                precise float _4096;
                                precise float _4097;
                                uint _4130;
                                uint _4139;
                                uint _4148;
                                uint _4157;
                                uint _4166;
                                precise float _4197;
                                precise float _4229;
                                precise float _4261;
                                bool _4322;
                                precise float _4343;
                                uint _4344;
                                precise float _4352;
                                uint _4353;
                                precise float _4360;
                                uint _4361;
                                for (;;)
                                {
                                    _4061 = WaveReadLaneFirst(_4059);
                                    uint _4063 = firstbitlow(_4061);
                                    uint _4064 = _4063 + (_4006 << 5u);
                                    uint _4066 = _4064 << 1u;
                                    _4067 = _4064 * 9u;
                                    uint _4072 = (_4067 + 2u) << 4u;
                                    uint _4073 = (_4067 + 7u) << 4u;
                                    _4075 = 1u << ((_4063 & 31u) & 31u);
                                    uint _4085 = min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 160u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT);
                                    precise float4 _4089 = heap_buf(_4085).Load(min(_4066, 134217727u));
                                    _4090 = _4089.x;
                                    _4091 = _4089.y;
                                    _4092 = _4089.z;
                                    precise float4 _4094 = heap_buf(_4085).Load(min((_4066 | 1u), 134217727u));
                                    _4095 = _4094.x;
                                    _4096 = _4094.y;
                                    _4097 = _4094.z;
                                    _4130 = asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4072 + 12u) & 4294967292u))) >> 2u) * 4 + 0)));
                                    _4139 = asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4072 + 16u) & 4294967292u))) >> 2u) * 4 + 0)));
                                    _4148 = asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4072 + 20u) & 4294967292u))) >> 2u) * 4 + 0)));
                                    _4157 = asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4072 + 24u) & 4294967292u))) >> 2u) * 4 + 0)));
                                    _4166 = asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4072 + 28u) & 4294967292u))) >> 2u) * 4 + 0)));
                                    precise float _4173 = asfloat(heap_bab(_1077).Load<uint>((((_1076 + (_4073 & 4294967292u))) >> 2u) * 4 + 0));
                                    precise float _4181 = asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 4u) & 4294967292u))) >> 2u) * 4 + 0));
                                    precise float _4189 = asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 8u) & 4294967292u))) >> 2u) * 4 + 0));
                                    _4197 = asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 12u) & 4294967292u))) >> 2u) * 4 + 0));
                                    _4229 = asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 28u) & 4294967292u))) >> 2u) * 4 + 0));
                                    _4261 = asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 44u) & 4294967292u))) >> 2u) * 4 + 0));
                                    precise float _4285 = asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 56u) & 4294967292u))) >> 2u) * 4 + 0));
                                    precise float _4296 = _3864 - asfloat(heap_bab(_1077).Load<uint>((((_1076 + (_4072 & 4294967292u))) >> 2u) * 4 + 0));
                                    precise float _4297 = _3863 - asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4072 + 4u) & 4294967292u))) >> 2u) * 4 + 0));
                                    precise float _4298 = _3871 - asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4072 + 8u) & 4294967292u))) >> 2u) * 4 + 0));
                                    precise float _4302 = _4189 * _4296;
                                    bool _4304 = _4296 == 0.0f;
                                    precise float _4307 = _4181 * _4296;
                                    precise float _4311 = _4173 * _4296;
                                    _4322 = ((_4166 >> 2u) & 1u) != 1u;
                                    precise float _4323 = asfloat(((_4285 < 0.0f) || (_4285 > 0.0f)) ? asuint(_4285) : 953267991u);
                                    precise float _4324 = _4323 + _4323;
                                    precise float _4325 = mad(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 40u) & 4294967292u))) >> 2u) * 4 + 0)), _4298, mad(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 24u) & 4294967292u))) >> 2u) * 4 + 0)), _4297, ((_4189 == 0.0f) || _4304) ? 0.0f : _4302));
                                    precise float _4326 = mad(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 36u) & 4294967292u))) >> 2u) * 4 + 0)), _4298, mad(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 20u) & 4294967292u))) >> 2u) * 4 + 0)), _4297, ((_4181 == 0.0f) || _4304) ? 0.0f : _4307));
                                    precise float _4327 = mad(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 32u) & 4294967292u))) >> 2u) * 4 + 0)), _4298, mad(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 16u) & 4294967292u))) >> 2u) * 4 + 0)), _4297, ((_4173 == 0.0f) || _4304) ? 0.0f : _4311));
                                    precise float _4328 = 1.0f / _4324;
                                    precise float _4330 = 4.0f * _4326;
                                    precise float _4333 = (-0.0f) - _4285;
                                    precise float _4334 = mad(_4333, _4326, mad(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 52u) & 4294967292u))) >> 2u) * 4 + 0)), _4325, 1.0f));
                                    precise float _4335 = _4334 * _4334;
                                    precise float _4338 = sqrt(mad(_4323, (_4326 == 0.0f) ? 0.0f : _4330, _4335)) - _4334;
                                    precise float _4339 = _4338 * _4328;
                                    _4343 = ((_4338 == 0.0f) || (_4328 == 0.0f)) ? 0.0f : _4339;
                                    _4344 = asuint(_4343);
                                    precise float _4347 = 1.0f / mad(_4343, _4285, 1.0f);
                                    precise float _4348 = _4325 * _4347;
                                    _4352 = ((_4325 == 0.0f) || (_4347 == 0.0f)) ? 0.0f : _4348;
                                    _4353 = asuint(_4352);
                                    precise float _4355 = 1.0f / mad(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 48u) & 4294967292u))) >> 2u) * 4 + 0)), _4352, mad(_4343, asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4073 + 60u) & 4294967292u))) >> 2u) * 4 + 0)), 1.0f));
                                    precise float _4356 = _4327 * _4355;
                                    _4360 = ((_4327 == 0.0f) || (_4355 == 0.0f)) ? 0.0f : _4356;
                                    _4361 = asuint(_4360);
                                    uint _4370;
                                    uint _4371;
                                    uint _4372;
                                    if (_4322)
                                    {
                                        precise float _4365 = _4343 * _4343;
                                        uint _4369 = asuint(sqrt(mad(_4360, _4360, mad(_4352, _4352, _4365))));
                                        _4370 = _4369;
                                        _4371 = _4369;
                                        _4372 = _4369;
                                    }
                                    else
                                    {
                                        _4370 = 2147483647u & _4353;
                                        _4371 = 2147483647u & _4344;
                                        _4372 = 2147483647u & _4361;
                                    }
                                    _4060 = _4075 ^ _4061;
                                    precise float _4374 = (-0.0f) - asfloat(_4372);
                                    precise float _4378 = (-0.0f) - asfloat(_4371);
                                    precise float _4383 = (-0.0f) - asfloat(_4370);
                                    precise float2 _4388 = spvUnpackHalf2x16((_4130 >> 16u) & 65535u);
                                    precise float _4389 = _4388.x;
                                    precise float _4390 = log2(clamp(mad(_4197, _4374, _4197), 0.0f, 1.0f));
                                    precise float2 _4394 = spvUnpackHalf2x16(_4130 & 65535u);
                                    precise float _4395 = _4394.x;
                                    precise float _4398 = log2(clamp(mad(_4229, _4378, _4229), 0.0f, 1.0f));
                                    precise float2 _4401 = spvUnpackHalf2x16((_4166 >> 16u) & 65535u);
                                    precise float _4402 = _4401.x;
                                    precise float _4412 = log2(clamp(mad(_4261, _4383, _4261), 0.0f, 1.0f));
                                    precise float _4413 = _4389 * _4390;
                                    precise float _4418 = _4395 * _4398;
                                    precise float _4424 = clamp(exp2(((_4389 == 0.0f) || (_4390 == 0.0f)) ? 0.0f : _4413), 0.0f, 1.0f);
                                    precise float _4425 = _4402 * _4412;
                                    precise float _4431 = clamp(exp2(((_4395 == 0.0f) || (_4398 == 0.0f)) ? 0.0f : _4418), 0.0f, 1.0f);
                                    precise float2 _4433 = spvUnpackHalf2x16(_4148 & 65535u);
                                    precise float _4434 = _4433.x;
                                    precise float _4435 = 0.0039215688593685626983642578125f * _4424;
                                    precise float _4438 = (_4424 == 0.0f) ? 0.0f : _4435;
                                    precise float _4440 = clamp(exp2(((_4402 == 0.0f) || (_4412 == 0.0f)) ? 0.0f : _4425), 0.0f, 1.0f);
                                    precise float2 _4442 = spvUnpackHalf2x16((_4148 >> 16u) & 65535u);
                                    precise float _4443 = _4442.x;
                                    precise float _4445 = float(asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((((_4067 + 6u) << 4u) | 12u) & 4294967292u))) >> 2u) * 4 + 0))) & 255u);
                                    precise float _4447 = _4438 * _4431;
                                    precise float _4451 = ((_4438 == 0.0f) || (_4431 == 0.0f)) ? 0.0f : _4447;
                                    precise float _4454 = _4451 * _4440;
                                    precise float _4458 = ((_4451 == 0.0f) || (_4440 == 0.0f)) ? 0.0f : _4454;
                                    precise float _4460 = _4445 * _4458;
                                    precise float _4464 = ((_4445 == 0.0f) || (_4458 == 0.0f)) ? 0.0f : _4460;
                                    uint _4466 = (_4067 + 4u) << 4u;
                                    uint _4579;
                                    if ((10000.0f <= _4443) || (0.0f == _4434))
                                    {
                                        _4579 = asuint(_4464);
                                    }
                                    else
                                    {
                                        uint _4475 = asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + (_4466 & 4294967292u))) >> 2u) * 4 + 0)));
                                        uint _4484 = asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4466 + 4u) & 4294967292u))) >> 2u) * 4 + 0)));
                                        uint _4493 = asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4466 + 12u) & 4294967292u))) >> 2u) * 4 + 0)));
                                        precise float _4536 = (-1.0f) + _4464;
                                        precise float _4538 = clamp(mad(heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1376u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp4, float3(mad(spvUnpackHalf2x16((_4475 >> 16u) & 65535u).x, _4360, spvUnpackHalf2x16(_4475 & 65535u).x), mad(spvUnpackHalf2x16((_4493 >> 16u) & 65535u).x, _4343, spvUnpackHalf2x16((_4484 >> 16u) & 65535u).x), mad(spvUnpackHalf2x16(_4493 & 65535u).x, _4352, spvUnpackHalf2x16(_4484 & 65535u).x)), 0.0f).x, _4443, _4434), 0.0f, 1.0f);
                                        precise float _4539 = 1.0f / _4538;
                                        uint _4540 = asuint(_4539);
                                        precise float _4541 = _4536 + _4538;
                                        uint _4545 = (_4540 >> 23u) & 255u;
                                        bool _4550 = _4545 == 255u;
                                        bool _4551 = (_4540 & 8388607u) == 0u;
                                        uint _4557 = _4550 ? 9u : ((_4545 == 0u) ? (_4551 ? 6u : 7u) : 8u);
                                        precise float _4571 = asfloat((((516u >> (((!_4551) && _4550) ? uint((_4540 & 4194304u) != 0u) : (((_4540 >> 31u) != 0u) ? (11u - _4557) : _4557))) & 1u) != 0u) ? (2147483647u & _4540) : _4540);
                                        precise float _4572 = _4571 * _4541;
                                        _4579 = asuint(clamp(((_4571 == 0.0f) || (_4541 == 0.0f)) ? 0.0f : _4572, 0.0f, 1.0f));
                                    }
                                    precise float _4583 = asfloat(_4579);
                                    precise float _4584 = _4090 * _4583;
                                    bool _4586 = _4583 == 0.0f;
                                    precise float _4588 = ((_4090 == 0.0f) || _4586) ? 0.0f : _4584;
                                    uint _4589 = asuint(_4588);
                                    precise float _4591 = _4091 * _4583;
                                    precise float _4594 = ((_4091 == 0.0f) || _4586) ? 0.0f : _4591;
                                    uint _4595 = asuint(_4594);
                                    precise float _4596 = _4092 * _4583;
                                    precise float _4599 = ((_4092 == 0.0f) || _4586) ? 0.0f : _4596;
                                    uint _4600 = asuint(_4599);
                                    precise float _4601 = _4095 * _4583;
                                    precise float _4604 = ((_4095 == 0.0f) || _4586) ? 0.0f : _4601;
                                    precise float _4606 = _4096 * _4583;
                                    precise float _4609 = ((_4096 == 0.0f) || _4586) ? 0.0f : _4606;
                                    precise float _4611 = _4097 * _4583;
                                    precise float _4614 = ((_4097 == 0.0f) || _4586) ? 0.0f : _4611;
                                    precise float _4622 = (((_4589 | _4595) & 2147483647u) == 0u) ? asfloat(_4589 & _4595) : max(_4588, _4594);
                                    uint _4624 = asuint(_4622);
                                    precise float _4630 = (((_4624 | _4600) & 2147483647u) == 0u) ? asfloat(_4624 & _4600) : max(_4622, _4599);
                                    precise float2 _4633 = spvUnpackHalf2x16(_4139 & 65535u);
                                    precise float _4634 = _4633.x;
                                    uint _4650 = asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((((_4067 + 5u) << 4u) | 12u) & 4294967292u))) >> 2u) * 4 + 0)));
                                    precise float _4653 = float((_4157 >> 8u) & 255u);
                                    precise float _4655 = float(_4157 & 255u);
                                    precise float _4662 = float(((_4166 >> 3u) & 31u) & 255u);
                                    precise float2 _4664 = spvUnpackHalf2x16((_4157 >> 16u) & 65535u);
                                    precise float _4665 = _4664.x;
                                    precise float _4666 = 0.0039215688593685626983642578125f * _4655;
                                    precise float _4668 = (_4655 == 0.0f) ? 0.0f : _4666;
                                    precise float _4670 = float(((_4166 >> 8u) & 31u) & 255u);
                                    precise float _4671 = 0.0039215688593685626983642578125f * _4653;
                                    precise float _4673 = (_4653 == 0.0f) ? 0.0f : _4671;
                                    precise float _4674 = _4634 * _4630;
                                    bool _4676 = _4630 == 0.0f;
                                    precise float _4678 = ((_4634 == 0.0f) || _4676) ? 0.0f : _4674;
                                    precise float _4680 = 0.0322580635547637939453125f * _4662;
                                    precise float _4683 = (_4662 == 0.0f) ? 0.0f : _4680;
                                    precise float _4684 = _4665 * _4630;
                                    precise float _4687 = ((_4665 == 0.0f) || _4676) ? 0.0f : _4684;
                                    precise float _4689 = 0.0322580635547637939453125f * _4670;
                                    precise float _4692 = _4673 * _4630;
                                    precise float _4695 = ((_4673 == 0.0f) || _4676) ? 0.0f : _4692;
                                    precise float _4697 = _4668 * _4630;
                                    precise float _4700 = ((_4668 == 0.0f) || _4676) ? 0.0f : _4697;
                                    precise float2 _4704 = spvUnpackHalf2x16(asuint(asfloat(heap_bab(_1077).Load<uint>((((_1076 + ((_4466 + 8u) & 4294967292u))) >> 2u) * 4 + 0))) & 65535u);
                                    precise float _4705 = _4704.x;
                                    precise float2 _4708 = spvUnpackHalf2x16(_4650 & 65535u);
                                    precise float _4709 = _4708.x;
                                    precise float2 _4711 = spvUnpackHalf2x16((_4650 >> 16u) & 65535u);
                                    precise float _4712 = _4711.x;
                                    precise float _4714 = _4709 * _4630;
                                    precise float _4717 = ((_4709 == 0.0f) || _4676) ? 0.0f : _4714;
                                    precise float _4719 = _4712 * _4630;
                                    precise float _4722 = ((_4712 == 0.0f) || _4676) ? 0.0f : _4719;
                                    precise float _4724 = _4705 * _4630;
                                    precise float _4727 = ((_4705 == 0.0f) || _4676) ? 0.0f : _4724;
                                    uint _4872;
                                    uint _4873;
                                    uint _4874;
                                    uint _4875;
                                    uint _4876;
                                    uint _4877;
                                    uint _4878;
                                    uint _4879;
                                    uint _4880;
                                    uint _4881;
                                    uint _4882;
                                    uint _4883;
                                    uint _4884;
                                    uint _4885;
                                    if ((_4166 & 3u) == 0u)
                                    {
                                        _4022 = _4021;
                                        _4024 = _4023;
                                        _4026 = _4025;
                                        _4028 = _4027;
                                        _4030 = _4029;
                                        _4032 = _4031;
                                        _4042 = _4041;
                                        _4872 = asuint(_4604);
                                        _4873 = asuint(_4609);
                                        _4874 = asuint(_4614);
                                        _4875 = asuint(_4630);
                                        _4876 = _4595;
                                        _4877 = _4600;
                                        _4878 = _4589;
                                        _4879 = asuint(_4678);
                                        _4880 = asuint(_4687);
                                        _4881 = asuint(_4695);
                                        _4882 = asuint(_4700);
                                        _4883 = asuint(_4717);
                                        _4884 = asuint(_4722);
                                        _4885 = asuint(_4727);
                                    }
                                    else
                                    {
                                        precise float _4729 = 1.0f - _4464;
                                        precise float _4731 = _4588 - asfloat(_4037);
                                        precise float _4733 = _4594 - asfloat(_4035);
                                        precise float _4735 = _4599 - asfloat(_4033);
                                        precise float _4737 = _4604 - asfloat(_4017);
                                        precise float _4739 = _4609 - asfloat(_4015);
                                        precise float _4741 = _4614 - asfloat(_4019);
                                        precise float _4743 = _4678 - asfloat(_4057);
                                        precise float _4745 = _4687 - asfloat(_4039);
                                        precise float _4747 = _4695 - asfloat(_4045);
                                        precise float _4749 = _4700 - asfloat(_4043);
                                        precise float _4751 = _4722 - asfloat(_4049);
                                        precise float _4753 = _4717 - asfloat(_4047);
                                        precise float _4755 = _4727 - asfloat(_4051);
                                        precise float _4757 = _4630 - asfloat(_4055);
                                        precise float _4758 = _4731 * _4464;
                                        bool _4760 = _4464 == 0.0f;
                                        precise float _4764 = _4733 * _4464;
                                        precise float _4769 = _4735 * _4464;
                                        precise float _4774 = asfloat(_4031);
                                        precise float _4775 = _4729 * _4774;
                                        bool _4776 = _4729 == 0.0f;
                                        precise float _4781 = asfloat(_4029);
                                        precise float _4782 = _4729 * _4781;
                                        precise float _4787 = asfloat(_4027);
                                        precise float _4788 = _4729 * _4787;
                                        precise float _4793 = asfloat(_4025);
                                        precise float _4794 = _4729 * _4793;
                                        precise float _4799 = asfloat(_4023);
                                        precise float _4800 = _4729 * _4799;
                                        precise float _4805 = asfloat(_4021);
                                        precise float _4806 = _4729 * _4805;
                                        precise float _4811 = asfloat(_4041);
                                        precise float _4812 = _4729 * _4811;
                                        precise float _4817 = _4737 * _4464;
                                        precise float _4822 = _4739 * _4464;
                                        precise float _4827 = _4741 * _4464;
                                        precise float _4832 = _4743 * _4464;
                                        precise float _4837 = _4745 * _4464;
                                        precise float _4842 = _4747 * _4464;
                                        precise float _4847 = _4749 * _4464;
                                        precise float _4852 = _4751 * _4464;
                                        precise float _4857 = _4753 * _4464;
                                        precise float _4862 = _4755 * _4464;
                                        precise float _4867 = _4757 * _4464;
                                        _4022 = asuint((_4776 || (_4805 == 0.0f)) ? 0.0f : _4806);
                                        _4024 = asuint((_4776 || (_4799 == 0.0f)) ? 0.0f : _4800);
                                        _4026 = asuint((_4776 || (_4793 == 0.0f)) ? 0.0f : _4794);
                                        _4028 = asuint((_4776 || (_4787 == 0.0f)) ? 0.0f : _4788);
                                        _4030 = asuint((_4776 || (_4781 == 0.0f)) ? 0.0f : _4782);
                                        _4032 = asuint((_4776 || (_4774 == 0.0f)) ? 0.0f : _4775);
                                        _4042 = asuint((_4776 || (_4811 == 0.0f)) ? 0.0f : _4812);
                                        _4872 = asuint(((_4737 == 0.0f) || _4760) ? 0.0f : _4817);
                                        _4873 = asuint(((_4739 == 0.0f) || _4760) ? 0.0f : _4822);
                                        _4874 = asuint(((_4741 == 0.0f) || _4760) ? 0.0f : _4827);
                                        _4875 = asuint(((_4757 == 0.0f) || _4760) ? 0.0f : _4867);
                                        _4876 = asuint(((_4733 == 0.0f) || _4760) ? 0.0f : _4764);
                                        _4877 = asuint(((_4735 == 0.0f) || _4760) ? 0.0f : _4769);
                                        _4878 = asuint(((_4731 == 0.0f) || _4760) ? 0.0f : _4758);
                                        _4879 = asuint(((_4743 == 0.0f) || _4760) ? 0.0f : _4832);
                                        _4880 = asuint(((_4745 == 0.0f) || _4760) ? 0.0f : _4837);
                                        _4881 = asuint(((_4747 == 0.0f) || _4760) ? 0.0f : _4842);
                                        _4882 = asuint(((_4749 == 0.0f) || _4760) ? 0.0f : _4847);
                                        _4883 = asuint(((_4753 == 0.0f) || _4760) ? 0.0f : _4857);
                                        _4884 = asuint(((_4751 == 0.0f) || _4760) ? 0.0f : _4852);
                                        _4885 = asuint(((_4755 == 0.0f) || _4760) ? 0.0f : _4862);
                                    }
                                    precise float _4888 = asfloat(_4033) + asfloat(_4877);
                                    _4034 = asuint(_4888);
                                    precise float _4891 = asfloat(_4035) + asfloat(_4876);
                                    _4036 = asuint(_4891);
                                    precise float _4892 = asfloat(_4053);
                                    precise float _4893 = _4892 - _4683;
                                    precise float _4894 = _4683 - _4892;
                                    precise float _4897 = asfloat(_4037) + asfloat(_4878);
                                    _4038 = asuint(_4897);
                                    precise float _4900 = asfloat(_4047) + asfloat(_4883);
                                    _4048 = asuint(_4900);
                                    precise float _4903 = asfloat(_4049) + asfloat(_4884);
                                    _4050 = asuint(_4903);
                                    precise float _4906 = asfloat(_4051) + asfloat(_4885);
                                    _4052 = asuint(_4906);
                                    precise float _4910 = asfloat(_4045) + asfloat(_4881);
                                    _4046 = asuint(_4910);
                                    precise float _4913 = asfloat(_4043) + asfloat(_4882);
                                    _4044 = asuint(_4913);
                                    precise float _4916 = asfloat(_4057) + asfloat(_4879);
                                    _4058 = asuint(_4916);
                                    precise float _4919 = asfloat(_4039) + asfloat(_4880);
                                    _4040 = asuint(_4919);
                                    precise float _4922 = asfloat(_4019) + asfloat(_4874);
                                    _4020 = asuint(_4922);
                                    precise float _4925 = asfloat(_4015) + asfloat(_4873);
                                    _4016 = asuint(_4925);
                                    precise float _4928 = asfloat(_4017) + asfloat(_4872);
                                    _4018 = asuint(_4928);
                                    precise float _4931 = asfloat(_4875) + asfloat(_4055);
                                    _4056 = asuint(_4931);
                                    _4054 = asuint(mad(mad((_4670 == 0.0f) ? 0.0f : _4689, _4893, _4894), _4464, _4892));
                                    if (_4061 == _4075)
                                    {
                                        _11838 = false;
                                        _11603 = false;
                                        break;
                                    }
                                    else
                                    {
                                        uint _4014 = _4013 + 1u;
                                        if (_4014 < 4096u)
                                        {
                                            _4013 = _4014;
                                            _4015 = _4016;
                                            _4017 = _4018;
                                            _4019 = _4020;
                                            _4021 = _4022;
                                            _4023 = _4024;
                                            _4025 = _4026;
                                            _4027 = _4028;
                                            _4029 = _4030;
                                            _4031 = _4032;
                                            _4033 = _4034;
                                            _4035 = _4036;
                                            _4037 = _4038;
                                            _4039 = _4040;
                                            _4041 = _4042;
                                            _4043 = _4044;
                                            _4045 = _4046;
                                            _4047 = _4048;
                                            _4049 = _4050;
                                            _4051 = _4052;
                                            _4053 = _4054;
                                            _4055 = _4056;
                                            _4057 = _4058;
                                            _4059 = _4060;
                                            continue;
                                        }
                                        else
                                        {
                                            _11838 = true;
                                            _11603 = true;
                                            break;
                                        }
                                    }
                                }
                                if (_11603)
                                {
                                    _11604 = _11838;
                                    _11666 = _800;
                                    _11668 = _800;
                                    _11670 = _800;
                                    _11672 = _800;
                                    _11674 = _800;
                                    _11676 = _800;
                                    _11678 = _800;
                                    _11680 = _800;
                                    _11682 = _800;
                                    _11684 = _800;
                                    _11686 = _800;
                                    _11688 = _800;
                                    _11690 = _800;
                                    _11692 = _800;
                                    _11694 = _800;
                                    _11696 = _800;
                                    _11698 = _800;
                                    _11700 = _800;
                                    _11702 = _800;
                                    _11704 = _800;
                                    _11706 = _800;
                                    _11708 = _800;
                                    break;
                                }
                                _3961 = _4016;
                                _3963 = _4018;
                                _3965 = _4020;
                                _3967 = _4022;
                                _3969 = _4024;
                                _3971 = _4026;
                                _3973 = _4028;
                                _3975 = _4030;
                                _3977 = _4032;
                                _3979 = _4034;
                                _3981 = _4036;
                                _3983 = _4038;
                                _3985 = _4040;
                                _3987 = _4042;
                                _3989 = _4044;
                                _3991 = _4046;
                                _3993 = _4048;
                                _3995 = _4050;
                                _3997 = _4052;
                                _3999 = _4054;
                                _4001 = _4056;
                                _4003 = _4058;
                            }
                            _4005 = _4006 + 1u;
                            if (_4005 > _3956)
                            {
                                _11604 = false;
                                _11666 = _3961;
                                _11668 = _3963;
                                _11670 = _3965;
                                _11672 = _3967;
                                _11674 = _3969;
                                _11676 = _3971;
                                _11678 = _3973;
                                _11680 = _3975;
                                _11682 = _3977;
                                _11684 = _3979;
                                _11686 = _3981;
                                _11688 = _3983;
                                _11690 = _3985;
                                _11692 = _3987;
                                _11694 = _3989;
                                _11696 = _3991;
                                _11698 = _3993;
                                _11700 = _3995;
                                _11702 = _3997;
                                _11704 = _3999;
                                _11706 = _4001;
                                _11708 = _4003;
                                break;
                            }
                            else
                            {
                                uint _3959 = _3958 + 1u;
                                if (_3959 < 4096u)
                                {
                                    _3958 = _3959;
                                    _3960 = _3961;
                                    _3962 = _3963;
                                    _3964 = _3965;
                                    _3966 = _3967;
                                    _3968 = _3969;
                                    _3970 = _3971;
                                    _3972 = _3973;
                                    _3974 = _3975;
                                    _3976 = _3977;
                                    _3978 = _3979;
                                    _3980 = _3981;
                                    _3982 = _3983;
                                    _3984 = _3985;
                                    _3986 = _3987;
                                    _3988 = _3989;
                                    _3990 = _3991;
                                    _3992 = _3993;
                                    _3994 = _3995;
                                    _3996 = _3997;
                                    _3998 = _3999;
                                    _4000 = _4001;
                                    _4002 = _4003;
                                    _4004 = _4005;
                                    continue;
                                }
                                else
                                {
                                    _11604 = true;
                                    _11666 = _3961;
                                    _11668 = _3963;
                                    _11670 = _3965;
                                    _11672 = _3967;
                                    _11674 = _3969;
                                    _11676 = _3971;
                                    _11678 = _3973;
                                    _11680 = _3975;
                                    _11682 = _3977;
                                    _11684 = _3979;
                                    _11686 = _3981;
                                    _11688 = _3983;
                                    _11690 = _3985;
                                    _11692 = _3987;
                                    _11694 = _3989;
                                    _11696 = _3991;
                                    _11698 = _3993;
                                    _11700 = _3995;
                                    _11702 = _3997;
                                    _11704 = _3999;
                                    _11706 = _4001;
                                    _11708 = _4003;
                                    break;
                                }
                            }
                        }
                        if (_11604)
                        {
                            _11600 = false;
                            _11620 = _800;
                            _11622 = _800;
                            _11624 = _800;
                            _11626 = _800;
                            _11628 = _800;
                            _11630 = _800;
                            _11632 = _800;
                            _11634 = _800;
                            _11636 = _800;
                            _11638 = _800;
                            _11640 = _800;
                            _11642 = _800;
                            _11644 = _800;
                            _11646 = _800;
                            _11648 = _800;
                            _11650 = _800;
                            _11652 = _800;
                            _11654 = _800;
                            _11656 = _800;
                            _11658 = _800;
                            _11660 = _800;
                            _11662 = _800;
                            _11664 = _800;
                            break;
                        }
                        _11777 = _11666;
                        _11779 = _11668;
                        _11781 = _11670;
                        _11783 = _11672;
                        _11785 = _11674;
                        _11787 = _11676;
                        _11789 = _11678;
                        _11791 = _11680;
                        _11793 = _11682;
                        _11795 = _11684;
                        _11797 = _11686;
                        _11799 = _11688;
                        _11801 = _11690;
                        _11803 = _11692;
                        _11805 = _11694;
                        _11807 = _11696;
                        _11809 = _11698;
                        _11811 = _11700;
                        _11813 = _11702;
                        _11815 = _11704;
                        _11817 = _11706;
                        _11819 = _11708;
                    }
                    _11778 = _11777;
                    _11780 = _11779;
                    _11782 = _11781;
                    _11784 = _11783;
                    _11786 = _11785;
                    _11788 = _11787;
                    _11790 = _11789;
                    _11792 = _11791;
                    _11794 = _11793;
                    _11796 = _11795;
                    _11798 = _11797;
                    _11800 = _11799;
                    _11802 = _11801;
                    _11804 = _11803;
                    _11806 = _11805;
                    _11808 = _11807;
                    _11810 = _11809;
                    _11812 = _11811;
                    _11814 = _11813;
                    _11816 = _11815;
                    _11818 = _11817;
                    _11820 = _11819;
                }
                _4938 = _11778;
                _4939 = _11780;
                _4940 = _11782;
                _4941 = _11784;
                _4942 = _11786;
                _4943 = _11788;
                _4944 = _11790;
                _4945 = _11792;
                _4946 = _11794;
                _4947 = _11796;
                _4948 = _11798;
                _4949 = _11800;
                _4950 = _11802;
                _4951 = _11804;
                _4952 = _11806;
                _4953 = _11808;
                _4954 = _11810;
                _4955 = _11812;
                _4956 = _11814;
                _4957 = _11816;
                _4958 = _11818;
                _4959 = _11820;
            }
            else
            {
                _4938 = _3845;
                _4939 = _3846;
                _4940 = _3847;
                _4941 = _2185;
                _4942 = _2180;
                _4943 = _2175;
                _4944 = _3505;
                _4945 = _3506;
                _4946 = _3507;
                _4947 = _3848;
                _4948 = _3850;
                _4949 = _3851;
                _4950 = _3873;
                _4951 = _3853;
                _4952 = _3854;
                _4953 = _3855;
                _4954 = _3856;
                _4955 = _3857;
                _4956 = _3921;
                _4957 = 0u;
                _4958 = _3861;
                _4959 = _3861;
            }
            precise float _4960 = asfloat(_4958);
            bool _4961 = 0.0f < _4960;
            precise float _4962 = 1.0f / _4960;
            precise float _4963 = _4961 ? _4962 : _4960;
            precise float _4964 = asfloat(_4950);
            precise float _4965 = _4963 * _4964;
            bool _4966 = _4963 == 0.0f;
            precise float _4970 = _4961 ? ((_4966 || (_4964 == 0.0f)) ? 0.0f : _4965) : _4964;
            precise float _4971 = asfloat(_4959);
            precise float _4972 = _4963 * _4971;
            precise float _4976 = _4961 ? ((_4966 || (_4971 == 0.0f)) ? 0.0f : _4972) : 1.0f;
            uint _4977 = asuint(_4976);
            precise float _4978 = asfloat(_4956);
            precise float _4979 = _4963 * _4978;
            precise float _4983 = _4961 ? ((_4966 || (_4978 == 0.0f)) ? 0.0f : _4979) : _4978;
            precise float _4984 = asfloat(_4955);
            precise float _4985 = _4963 * _4984;
            precise float _4989 = _4961 ? ((_4966 || (_4984 == 0.0f)) ? 0.0f : _4985) : _4984;
            precise float _4990 = asfloat(_4954);
            precise float _4991 = _4963 * _4990;
            precise float _4995 = _4961 ? ((_4966 || (_4990 == 0.0f)) ? 0.0f : _4991) : _4990;
            precise float _4996 = asfloat(_4952);
            precise float _4997 = _4963 * _4996;
            precise float _5001 = _4961 ? ((_4966 || (_4996 == 0.0f)) ? 0.0f : _4997) : _4996;
            precise float _5002 = asfloat(_4953);
            precise float _5003 = _4963 * _5002;
            precise float _5007 = _4961 ? ((_4966 || (_5002 == 0.0f)) ? 0.0f : _5003) : _5002;
            precise float _5008 = asfloat(_4951);
            precise float _5009 = _4963 * _5008;
            precise float _5013 = _4961 ? ((_4966 || (_5008 == 0.0f)) ? 0.0f : _5009) : _5008;
            precise float _5015 = clamp(mad(_3890.x, _1716, _3890.y), 0.0f, 1.0f);
            uint _5282;
            uint _5283;
            uint _5284;
            uint _5285;
            uint _5286;
            if (1.0f > _5015)
            {
                uint _11771;
                uint _11772;
                uint _11773;
                uint _11774;
                uint _11775;
                uint _11776;
                if (((0.0f < _4995) || (0.0f > _4995)) ? (!((0.0f < _4989) || (0.0f > _4989))) : true)
                {
                    _11771 = _4938;
                    _11772 = _4939;
                    _11773 = _4940;
                    _11774 = _4947;
                    _11775 = _4948;
                    _11776 = _4949;
                }
                else
                {
                    precise float _5025 = 1.0f / _4995;
                    uint _5029 = ((_135 + 480u)) >> 2u;
                    uint2 _row10 = heap_bab(_136).Load<uint2>((_5029 + 2u) * 4 + 0);
                    precise float4 _5037 = asfloat(uint4(_800, _800, _row10.x, _row10.y));
                    precise float _5038 = _5037.z;
                    precise float _5039 = _5037.w;
                    precise float _5040 = _5038 * _1748;
                    bool _5041 = _5038 == 0.0f;
                    precise float _5043 = (_5041 || _1755) ? 0.0f : _5040;
                    uint _5044 = asuint(_3890.z) * 3u;
                    precise float _5045 = _5038 * _1747;
                    precise float _5047 = (_5041 || _1751) ? 0.0f : _5045;
                    precise float _5049 = _5039 * _1749;
                    precise float _5053 = ((_5039 == 0.0f) || (_1749 == 0.0f)) ? 0.0f : _5049;
                    precise float _5062 = _3912 * _4983;
                    bool _5064 = _4983 == 0.0f;
                    precise float _5066 = ((_3912 == 0.0f) || _5064) ? 0.0f : _5062;
                    uint _5068 = ((uint((uint64_t(_5044) | (uint64_t(uint(int(_5044) >> int(31u))) << 32ull)) << 2ull) + 19812u) - 19796u) >> 2u;
                    uint _5073 = _5044 + 1u;
                    precise float _5074 = _3895 + (-1.0f);
                    precise float _5076 = _3913 * _4983;
                    precise float _5079 = ((_3913 == 0.0f) || _5064) ? 0.0f : _5076;
                    precise float _5086 = _3914 * _4983;
                    precise float _5089 = ((_3914 == 0.0f) || _5064) ? 0.0f : _5086;
                    precise float _5091 = _5074 * _5066;
                    bool _5092 = _5074 == 0.0f;
                    bool _5093 = _5066 == 0.0f;
                    uint _5097 = ((uint((uint64_t(_5073) | (uint64_t(uint(int(_5073) >> int(31u))) << 32ull)) << 2ull) + 19812u) - 19796u) >> 2u;
                    uint _5102 = _5044 + 2u;
                    precise float _5103 = _5074 * _5079;
                    bool _5104 = _5079 == 0.0f;
                    precise float _5108 = (-0.0f) - ((_5092 || _5093) ? 0.0f : _5091);
                    precise float _5116 = _5074 * _5089;
                    bool _5117 = _5089 == 0.0f;
                    precise float _5121 = _3895 * _5066;
                    bool _5122 = _3895 == 0.0f;
                    uint _5126 = ((uint((uint64_t(_5102) | (uint64_t(uint(int(_5102) >> int(31u))) << 32ull)) << 2ull) + 19812u) - 19796u) >> 2u;
                    uint _5131 = _5044 + 3u;
                    precise float _5132 = _3895 * _5079;
                    precise float _5136 = _3895 * _5089;
                    precise float _5145 = (-0.0f) - ((_5122 || _5093) ? 0.0f : _5121);
                    precise float _5148 = (-0.0f) - ((_5092 || _5104) ? 0.0f : _5103);
                    uint _5151 = ((uint((uint64_t(_5131) | (uint64_t(uint(int(_5131) >> int(31u))) << 32ull)) << 2ull) + 19812u) - 19796u) >> 2u;
                    uint _5156 = _5044 + 4u;
                    precise float _5157 = (-0.0f) - ((_5122 || _5104) ? 0.0f : _5132);
                    precise float _5160 = (-0.0f) - ((_5092 || _5117) ? 0.0f : _5116);
                    precise float _5168 = (-0.0f) - ((_5122 || _5117) ? 0.0f : _5136);
                    uint _5171 = _5044 + 5u;
                    uint _5173 = ((uint((uint64_t(_5156) | (uint64_t(uint(int(_5156) >> int(31u))) << 32ull)) << 2ull) + 19812u) - 19796u) >> 2u;
                    uint _5193 = ((uint((uint64_t(_5171) | (uint64_t(uint(int(_5171) >> int(31u))) << 32ull)) << 2ull) + 19812u) - 19796u) >> 2u;
                    uint _5213 = min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1376u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT);
                    precise float4 _5218 = heap_tex3d(_5213).SampleLevel(samp4, float3(mad(asfloat(_75[(_5068 > 74u) ? 74u : _5068]), _4983, mad(_5043, 4.0f, _5145)), mad(asfloat(_75[(_5097 > 74u) ? 74u : _5097]), _4983, mad(_5047, 4.0f, _5157)), mad(asfloat(_75[(_5126 > 74u) ? 74u : _5126]), _4983, mad(_5053, 4.0f, _5168))), 0.0f);
                    precise float _5220 = _5218.x;
                    precise float _5224 = _5220 - _4989;
                    precise float _5225 = heap_tex3d(_5213).SampleLevel(samp4, float3(mad(asfloat(_75[(_5151 > 74u) ? 74u : _5151]), _4983, mad(_5043, 4.0f, _5108)), mad(asfloat(_75[(_5173 > 74u) ? 74u : _5173]), _4983, mad(_5047, 4.0f, _5148)), mad(asfloat(_75[(_5193 > 74u) ? 74u : _5193]), _4983, mad(_5053, 4.0f, _5160))), 0.0f).x - _5220;
                    precise float _5226 = mad(_3895, _5225, _5224);
                    precise float _5227 = _5226 * _5025;
                    precise float _5232 = clamp(((_5226 == 0.0f) || (_5025 == 0.0f)) ? 0.0f : _5227, 0.0f, 1.0f);
                    precise float _5233 = _5232 * _5232;
                    precise float _5234 = (-2.0f) * _5232;
                    precise float _5235 = _5234 + 3.0f;
                    precise float _5237 = _5233 * _5235;
                    precise float _5242 = (-0.0f) - _5233;
                    precise float _5244 = mad(mad(_5242, _5235, 1.0f), _5015, ((_5233 == 0.0f) || (_5235 == 0.0f)) ? 0.0f : _5237);
                    precise float _5245 = asfloat(_4949);
                    precise float _5246 = _5244 * _5245;
                    bool _5247 = _5244 == 0.0f;
                    precise float _5252 = asfloat(_4948);
                    precise float _5253 = _5244 * _5252;
                    precise float _5258 = asfloat(_4947);
                    precise float _5259 = _5244 * _5258;
                    precise float _5264 = asfloat(_4939);
                    precise float _5265 = _5244 * _5264;
                    precise float _5270 = asfloat(_4938);
                    precise float _5271 = _5244 * _5270;
                    precise float _5276 = asfloat(_4940);
                    precise float _5277 = _5244 * _5276;
                    _11771 = asuint((_5247 || (_5270 == 0.0f)) ? 0.0f : _5271);
                    _11772 = asuint((_5247 || (_5264 == 0.0f)) ? 0.0f : _5265);
                    _11773 = asuint((_5247 || (_5276 == 0.0f)) ? 0.0f : _5277);
                    _11774 = asuint((_5247 || (_5258 == 0.0f)) ? 0.0f : _5259);
                    _11775 = asuint((_5247 || (_5252 == 0.0f)) ? 0.0f : _5253);
                    _11776 = asuint((_5247 || (_5245 == 0.0f)) ? 0.0f : _5246);
                }
                _5282 = _11771;
                _5283 = _11772;
                _5284 = _11773;
                _5285 = _11774;
                _5286 = _11775;
                _1715 = _11776;
            }
            else
            {
                _5282 = _4938;
                _5283 = _4939;
                _5284 = _4940;
                _5285 = _4947;
                _5286 = _4948;
                _1715 = _4949;
            }
            uint _5296 = asuint(asfloat(table_lists.Load<uint>((((((_112 + 608u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
            bool _5298 = (_5296 >> 31u) != 0u;
            uint _5301 = _5298 ? (_5296 << 4u) : 0u;
            uint _5302 = min((_5298 ? HEAP_VIEW_SLOT : _5296), NULL_SLOT);
            uint _5306 = ((_5301 + 528u)) >> 2u;
            precise float4 _5319 = asfloat(heap_bab(_5302).Load<uint4>(_5306 * 4 + 0));
            precise float _5320 = _5319.x;
            uint _5326 = ((_5301 + 544u)) >> 2u;
            precise float4 _5339 = asfloat(heap_bab(_5302).Load<uint4>(_5326 * 4 + 0));
            precise float _5340 = _5339.x;
            uint _5347 = ((_5301 + 560u)) >> 2u;
            precise float4 _5360 = asfloat(heap_bab(_5302).Load<uint4>(_5347 * 4 + 0));
            precise float _5361 = _5360.x;
            precise float _5365 = _5320 * _3864;
            bool _5367 = _3864 == 0.0f;
            precise float _5370 = _5340 * _3864;
            precise float _5374 = _5361 * _3864;
            precise float _5384 = _5319.w + mad(_5319.z, _3871, mad(_5319.y, _3863, ((_5320 == 0.0f) || _5367) ? 0.0f : _5365));
            precise float _5385 = _5339.w + mad(_5339.z, _3871, mad(_5339.y, _3863, ((_5340 == 0.0f) || _5367) ? 0.0f : _5370));
            precise float _5386 = _5360.w + mad(_5360.z, _3871, mad(_5360.y, _3863, ((_5361 == 0.0f) || _5367) ? 0.0f : _5374));
            precise float _5387 = mad(_5384, 2.0f, -1.0f);
            precise float _5389 = mad(_5385, 2.0f, -1.0f);
            uint _5395 = 2147483647u & asuint(_5387);
            uint _5396 = 2147483647u & asuint(_5389);
            uint _5436;
            uint _5437;
            uint _5438;
            uint _5439;
            if ((abs(_5389) > 1.0f) || (abs(_5387) > 1.0f))
            {
                _5436 = 1065353216u;
                _5437 = 0u;
                _5438 = 0u;
                _5439 = 0u;
            }
            else
            {
                precise float4 _5411 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2048u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp0, float2(_5384, _5385), 1.0f);
                precise float _5428 = (-0.89999997615814208984375f) + ((((_5395 | _5396) & 2147483647u) == 0u) ? asfloat(_5395 & _5396) : max(asfloat(_5395), asfloat(_5396)));
                precise float _5430 = 10.0f * _5428;
                _5436 = asuint(clamp((_5428 == 0.0f) ? 0.0f : _5430, 0.0f, 1.0f));
                _5437 = asuint(_5411.x);
                _5438 = asuint(_5411.y);
                _5439 = asuint(_5411.z);
            }
            precise float _5442 = (-0.0f) - asfloat(_5437);
            precise float _5443 = mad(asfloat(_5438), _5386, _5442);
            precise float _5448 = ((asuint(_5443) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _5443);
            uint _5452 = _5439 | asuint(_5448);
            precise float _5456 = ((_5452 & 2147483647u) == 0u) ? asfloat(_5452) : min(asfloat(_5439), _5448);
            precise float _5457 = (-1.44269502162933349609375f) * _5456;
            uint _5463 = ((_135 + 1088u)) >> 2u;
            uint2 _row11 = heap_bab(_136).Load<uint2>((_5463 + 1u) * 4 + 0);
            precise float3 _5471 = asfloat(uint3(_800, _row11.x, _row11.y));
            uint _5477 = ((_135 + 2960u)) >> 2u;
            uint2 _row12 = heap_bab(_136).Load<uint2>((_5477 + 2u) * 4 + 0);
            precise float4 _5485 = asfloat(uint4(_800, _800, _row12.x, _row12.y));
            precise float _5499 = _5471.y + exp2((_5456 == 0.0f) ? 0.0f : _5457);
            precise float _5502 = clamp(mad(_1716, _5485.z, _5485.w), 0.0f, 1.0f);
            bool _5503 = asuint(asfloat(uint4(_800, _800, _800, heap_bab(_5302).Load<uint>(((((_5301 + 48u)) >> 2u) + 3u) * 4 + 0))).w) == 0u;
            precise float _5508 = clamp(((asuint(_5499) & 2147483647u) == 0u) ? _5499 : max(_5499, _5499), 0.0f, 1.0f);
            precise float _5509 = 1.0f - _5499;
            precise float _5510 = clamp(_5509, 0.0f, 1.0f);
            precise float _5511 = _5502 * _4976;
            bool _5513 = _4976 == 0.0f;
            precise float _5515 = ((_5502 == 0.0f) || _5513) ? 0.0f : _5511;
            uint _5516 = asuint(_5515);
            precise float _5517 = _5471.z - _5508;
            precise float _5518 = asfloat(_5436);
            precise float _5519 = _5510 * _5518;
            precise float _5524 = mad(_5517, _5518, _5508);
            uint _7041;
            uint _7042;
            uint _7043;
            uint _7044;
            uint _7045;
            uint _7046;
            if (_5503)
            {
                _7041 = 1065353216u;
                _7042 = 1065353216u;
                _7043 = 1065353216u;
                _7044 = _5516;
                _7045 = _5516;
                _7046 = _5516;
            }
            else
            {
                uint _11740;
                uint _11743;
                uint _11746;
                uint _11749;
                uint _11752;
                uint _11755;
                if (_1315 > _1739)
                {
                    precise float _5526 = (-16.0f) + _1716;
                    precise float _5528 = 0.071428574621677398681640625f * _5526;
                    uint _5540 = asuint(asfloat(table_lists.Load<uint>(((((_112 >> 5u) << 2u)) >> 2u) * 4 + 0)));
                    bool _5542 = (_5540 >> 31u) != 0u;
                    uint _5545 = min((_5542 ? HEAP_VIEW_SLOT : _5540), NULL_SLOT);
                    uint _5555 = _5542 ? (_5540 << 4u) : asuint(asfloat(view_shifts.Load<uint>((((min(_5540, 2097151u) << 2u)) >> 2u) * 4 + 0)));
                    uint _5556 = 272u + _5555;
                    uint _5565 = 276u + _5555;
                    uint _5574 = 280u + _5555;
                    uint _5593 = asuint(asfloat(uint2(_800, heap_bab(_5302).Load<uint>(((((_5301 + 448u)) >> 2u) + 1u) * 4 + 0))).y);
                    precise float3 _5602 = asfloat(uint3(_800, _800, heap_bab(_5302).Load<uint>(((((_5301 + 368u)) >> 2u) + 2u) * 4 + 0)));
                    precise float _5603 = _5602.z;
                    precise float _5604 = (-0.0f) - asfloat(heap_bab(_5545).Load<uint>(((_5565) >> 2u) * 4 + 0));
                    precise float _5605 = _1232 * _5604;
                    bool _5609 = _5593 != 0u;
                    precise float _5610 = _5603 + _5603;
                    precise float _5611 = (-0.0f) - asfloat(heap_bab(_5545).Load<uint>(((_5556) >> 2u) * 4 + 0));
                    precise float _5614 = 0.5f - _5610;
                    precise float _5615 = (-0.0f) - asfloat(heap_bab(_5545).Load<uint>(((_5574) >> 2u) * 4 + 0));
                    precise float _5616 = mad(_1240, _5615, mad(_1236, _5611, (_1374 || (_5604 == 0.0f)) ? 0.0f : _5605));
                    uint _5618 = (_5301) >> 2u;
                    precise float3 _5628 = asfloat(heap_bab(_5302).Load<uint3>(_5618 * 4 + 0));
                    precise float _5629 = _5628.x;
                    precise float _5630 = _5628.y;
                    precise float _5631 = _5628.z;
                    uint _5634 = ((_5301 + 16u)) >> 2u;
                    precise float3 _5644 = asfloat(heap_bab(_5302).Load<uint3>(_5634 * 4 + 0));
                    precise float _5645 = _5644.x;
                    precise float _5646 = _5644.y;
                    precise float _5647 = _5644.z;
                    uint _5650 = ((_5301 + 32u)) >> 2u;
                    precise float3 _5660 = asfloat(heap_bab(_5302).Load<uint3>(_5650 * 4 + 0));
                    precise float _5661 = _5660.x;
                    precise float _5662 = _5660.y;
                    precise float _5663 = _5660.z;
                    precise float _5664 = _5616 * _5616;
                    precise float _5670 = _1344 + (-2.0f);
                    precise float _5671 = (-0.0f) - mad(mad(_5664, -0.698131024837493896484375f, -0.872663974761962890625f), _5616, 1.57079637050628662109375f);
                    precise float _5672 = 0.3183098733425140380859375f * _5671;
                    precise float _5676 = ((_5671 == 0.0f) ? 0.0f : _5672) + 1.0f;
                    precise float _5677 = clamp(_5676, 0.0f, 1.0f);
                    precise float _5678 = _5629 * _3864;
                    bool _5679 = _5629 == 0.0f;
                    precise float _5682 = _5630 * _3864;
                    bool _5683 = _5630 == 0.0f;
                    precise float _5686 = _5631 * _3864;
                    bool _5687 = _5631 == 0.0f;
                    uint _5697 = ((_5301 + 144u)) >> 2u;
                    precise float3 _5707 = asfloat(heap_bab(_5302).Load<uint3>(_5697 * 4 + 0));
                    precise float _5708 = _5707.x;
                    precise float _5709 = _5707.y;
                    precise float _5710 = _5707.z;
                    uint _5713 = ((_5301 + 160u)) >> 2u;
                    precise float3 _5723 = asfloat(heap_bab(_5302).Load<uint3>(_5713 * 4 + 0));
                    precise float _5724 = _5723.x;
                    precise float _5725 = _5723.y;
                    precise float _5726 = _5723.z;
                    uint _5729 = ((_5301 + 176u)) >> 2u;
                    precise float3 _5739 = asfloat(heap_bab(_5302).Load<uint3>(_5729 * 4 + 0));
                    precise float _5740 = _5739.x;
                    precise float _5741 = _5739.y;
                    precise float _5742 = _5739.z;
                    uint _5745 = ((_5301 + 192u)) >> 2u;
                    precise float3 _5755 = asfloat(heap_bab(_5302).Load<uint3>(_5745 * 4 + 0));
                    precise float _5756 = _5755.x;
                    precise float _5757 = _5755.y;
                    precise float _5758 = _5755.z;
                    uint _5762 = ((_5301 + 208u)) >> 2u;
                    precise float3 _5772 = asfloat(heap_bab(_5302).Load<uint3>(_5762 * 4 + 0));
                    precise float _5773 = _5772.x;
                    uint _5774 = asuint(_5773);
                    precise float _5775 = _5772.y;
                    uint _5776 = asuint(_5775);
                    precise float _5777 = _5772.z;
                    uint _5778 = asuint(_5777);
                    uint _5781 = ((_5301 + 224u)) >> 2u;
                    precise float3 _5791 = asfloat(heap_bab(_5302).Load<uint3>(_5781 * 4 + 0));
                    precise float _5792 = _5791.x;
                    precise float _5793 = _5791.y;
                    precise float _5794 = _5791.z;
                    uint _5798 = ((_5301 + 240u)) >> 2u;
                    precise float3 _5808 = asfloat(heap_bab(_5302).Load<uint3>(_5798 * 4 + 0));
                    precise float _5809 = _5808.x;
                    precise float _5810 = _5808.y;
                    precise float _5811 = _5808.z;
                    uint _5814 = ((_5301 + 256u)) >> 2u;
                    precise float3 _5824 = asfloat(heap_bab(_5302).Load<uint3>(_5814 * 4 + 0));
                    precise float _5825 = _5824.x;
                    precise float _5826 = _5824.y;
                    precise float _5827 = _5824.z;
                    precise float _5828 = (-0.0f) - _5677;
                    precise float _5830 = mad(_5661, _3871, mad(_5645, _3863, (_5679 || _5367) ? 0.0f : _5678));
                    precise float _5831 = mad(_5662, _3871, mad(_5646, _3863, (_5683 || _5367) ? 0.0f : _5682));
                    precise float _5832 = mad(_5663, _3871, mad(_5647, _3863, (_5687 || _5367) ? 0.0f : _5686));
                    precise float _5834 = round(mad(mad(_5828, _5670, -1.0f), clamp((_5526 == 0.0f) ? 0.0f : _5528, 0.0f, 1.0f), mad(_5677, _5670, 2.0f)));
                    uint _5835 = asuint(_5834);
                    precise float _5842 = (((1065353216u | _5835) & 2147483647u) == 0u) ? asfloat(1065353216u & _5835) : max(1.0f, _5834);
                    precise float _5844 = mad(_5708, _5830, _5773);
                    precise float _5846 = mad(_5709, _5831, _5775);
                    precise float _5848 = mad(_5710, _5832, _5777);
                    precise float _5850 = abs(_5844);
                    precise float _5851 = abs(_5846);
                    uint _5853 = asuint(_5850);
                    uint _5854 = asuint(_5851);
                    precise float _5860 = (((_5853 | _5854) & 2147483647u) == 0u) ? asfloat(_5853 & _5854) : max(_5850, _5851);
                    uint _5861 = asuint(_5860);
                    uint _5884;
                    if (_5593 == 0u)
                    {
                        _5884 = _5861;
                    }
                    else
                    {
                        precise float _5862 = (-0.5f) + _5848;
                        precise float _5864 = (-0.4000000059604644775390625f) + abs(_5862);
                        precise float _5870 = ((asuint(_5864) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _5864);
                        precise float _5871 = 5.000000476837158203125f * _5870;
                        precise float _5874 = (_5870 == 0.0f) ? 0.0f : _5871;
                        uint _5875 = asuint(_5874);
                        _5884 = asuint((((_5875 | _5861) & 2147483647u) == 0u) ? asfloat(_5875 & _5861) : max(_5874, _5860));
                    }
                    uint _5899;
                    if (_5614 > asfloat(_5884))
                    {
                        uint _5887 = 1324u + _294;
                        _5899 = (asuint(asfloat(heap_bab(_284).Load<uint>(((_5887) >> 2u) * 4 + 0))) == 1065353216u) ? 9u : 8u;
                    }
                    else
                    {
                        _5899 = 8u;
                    }
                    precise float _5900 = mad(_5724, _5830, _5792);
                    precise float _5902 = mad(_5725, _5831, _5793);
                    precise float _5904 = mad(_5726, _5832, _5794);
                    precise float _5906 = abs(_5900);
                    precise float _5907 = abs(_5902);
                    uint _5909 = asuint(_5906);
                    uint _5910 = asuint(_5907);
                    precise float _5916 = (((_5909 | _5910) & 2147483647u) == 0u) ? asfloat(_5909 & _5910) : max(_5906, _5907);
                    uint _5917 = asuint(_5916);
                    uint _5938;
                    if (_5609)
                    {
                        precise float _5918 = (-0.5f) + _5904;
                        precise float _5920 = (-0.4000000059604644775390625f) + abs(_5918);
                        precise float _5925 = ((asuint(_5920) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _5920);
                        precise float _5926 = 5.000000476837158203125f * _5925;
                        precise float _5928 = (_5925 == 0.0f) ? 0.0f : _5926;
                        uint _5929 = asuint(_5928);
                        _5938 = asuint((((_5929 | _5917) & 2147483647u) == 0u) ? asfloat(_5929 & _5917) : max(_5928, _5916));
                    }
                    else
                    {
                        _5938 = _5917;
                    }
                    uint _5942 = (_5614 > asfloat(_5938)) ? (2u | _5899) : _5899;
                    precise float _5943 = mad(_5740, _5830, _5809);
                    precise float _5945 = mad(_5741, _5831, _5810);
                    precise float _5947 = mad(_5742, _5832, _5811);
                    precise float _5949 = abs(_5943);
                    precise float _5950 = abs(_5945);
                    uint _5952 = asuint(_5949);
                    uint _5953 = asuint(_5950);
                    precise float _5959 = (((_5952 | _5953) & 2147483647u) == 0u) ? asfloat(_5952 & _5953) : max(_5949, _5950);
                    uint _5960 = asuint(_5959);
                    uint _5981;
                    if (_5609)
                    {
                        precise float _5961 = (-0.5f) + _5947;
                        precise float _5963 = (-0.4000000059604644775390625f) + abs(_5961);
                        precise float _5968 = ((asuint(_5963) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _5963);
                        precise float _5969 = 5.000000476837158203125f * _5968;
                        precise float _5971 = (_5968 == 0.0f) ? 0.0f : _5969;
                        uint _5972 = asuint(_5971);
                        _5981 = asuint((((_5972 | _5960) & 2147483647u) == 0u) ? asfloat(_5972 & _5960) : max(_5971, _5959));
                    }
                    else
                    {
                        _5981 = _5960;
                    }
                    precise float _5986 = mad(_5757, _5831, _5826);
                    precise float _5988 = mad(_5756, _5830, _5825);
                    precise float _5990 = mad(_5758, _5832, _5827);
                    precise float _5992 = abs(_5988);
                    precise float _5993 = abs(_5986);
                    uint _5995 = asuint(_5992);
                    uint _5996 = asuint(_5993);
                    precise float _6002 = (((_5995 | _5996) & 2147483647u) == 0u) ? asfloat(_5995 & _5996) : max(_5992, _5993);
                    uint _6003 = asuint(_6002);
                    uint _6024;
                    if (_5609)
                    {
                        precise float _6004 = (-0.5f) + _5990;
                        precise float _6006 = (-0.4000000059604644775390625f) + abs(_6004);
                        precise float _6011 = ((asuint(_6006) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6006);
                        precise float _6012 = 5.000000476837158203125f * _6011;
                        precise float _6014 = (_6011 == 0.0f) ? 0.0f : _6012;
                        uint _6015 = asuint(_6014);
                        _6024 = asuint((((_6015 | _6003) & 2147483647u) == 0u) ? asfloat(_6015 & _6003) : max(_6014, _6002));
                    }
                    else
                    {
                        _6024 = _6003;
                    }
                    uint _6025 = firstbitlow((_5614 > asfloat(_5981)) ? (4u | _5942) : _5942);
                    bool _6026 = 1u == _6025;
                    bool _6027 = 2u == _6025;
                    bool _6028 = 3u == _6025;
                    precise float _6033 = 0.5f + float(int(_6025));
                    uint _6036 = _6027 ? asuint(_5947) : (_6026 ? asuint(_5904) : asuint(_5848));
                    uint _6038 = _6028 ? asuint(_5988) : (_6027 ? asuint(_5943) : (_6026 ? asuint(_5900) : asuint(_5844)));
                    uint _6039 = _6028 ? asuint(_5990) : _6036;
                    precise float _6041 = _6033 + asfloat(_6028 ? asuint(_5986) : (_6027 ? asuint(_5945) : (_6026 ? asuint(_5902) : asuint(_5846))));
                    precise float _6043 = 0.5f + asfloat(_6038);
                    uint _6044 = asuint(_6043);
                    precise float _6045 = 0.25f * _6041;
                    precise float _6047 = (_6041 == 0.0f) ? 0.0f : _6045;
                    uint _6048 = asuint(_6047);
                    bool _6049 = 1.0f < _5842;
                    uint _6896;
                    uint _6897;
                    uint _6898;
                    uint _6899;
                    uint _6900;
                    uint _6901;
                    uint _6902;
                    uint _6903;
                    uint _6904;
                    uint _6905;
                    uint _6906;
                    uint _6907;
                    if (_6049)
                    {
                        precise float _6050 = _1737 + _1716;
                        precise float _6054 = 1.0f / _5842;
                        precise float _6057 = _733 + mad(_1716, _609, _883);
                        precise float _6059 = _734 + mad(_1716, _610, _836);
                        precise float _6060 = _733 + mad(_6050, _609, _883);
                        precise float _6061 = _734 + mad(_6050, _610, _836);
                        precise float _6062 = _735 + mad(_6050, _611, _838);
                        precise float _6063 = _735 + mad(_1716, _611, _838);
                        precise float _6064 = _1186 * _6054;
                        bool _6066 = _6054 == 0.0f;
                        precise float _6068 = ((_1186 == 0.0f) || _6066) ? 0.0f : _6064;
                        precise float _6069 = _5629 * _6057;
                        bool _6070 = _6057 == 0.0f;
                        precise float _6073 = _5630 * _6057;
                        precise float _6076 = _5631 * _6057;
                        precise float _6079 = _5629 * _6060;
                        bool _6080 = _6060 == 0.0f;
                        precise float _6083 = _5630 * _6060;
                        precise float _6086 = _5631 * _6060;
                        precise float _6095 = mad(_5661, _6063, mad(_5645, _6059, (_5679 || _6070) ? 0.0f : _6069));
                        precise float _6097 = mad(_5662, _6063, mad(_5646, _6059, (_5683 || _6070) ? 0.0f : _6073));
                        precise float _6099 = (-1.0f) + _1186;
                        precise float _6101 = mad(_5663, _6063, mad(_5647, _6059, (_5687 || _6070) ? 0.0f : _6076));
                        precise float _6102 = mad(_5661, _6062, mad(_5645, _6061, (_5679 || _6080) ? 0.0f : _6079)) - _6095;
                        uint _6103 = asuint(_6102);
                        precise float _6104 = mad(_5662, _6062, mad(_5646, _6061, (_5683 || _6080) ? 0.0f : _6083)) - _6097;
                        precise float _6105 = _6099 + _5842;
                        uint _6106 = asuint(_6105);
                        precise float _6107 = mad(_5663, _6062, mad(_5647, _6061, (_5687 || _6080) ? 0.0f : _6086)) - _6101;
                        precise float _6108 = mad(_6068, _6102, _6095);
                        uint _6109 = asuint(_6108);
                        precise float _6110 = mad(_6068, _6104, _6097);
                        precise float _6111 = _6105 * _6054;
                        precise float _6114 = ((_6105 == 0.0f) || _6066) ? 0.0f : _6111;
                        precise float _6115 = mad(_6068, _6107, _6101);
                        uint _6116 = asuint(_6115);
                        precise float _6117 = mad(_5708, _6108, _5773);
                        precise float _6119 = mad(_5709, _6110, _5775);
                        precise float _6121 = mad(_6114, _6102, _6095);
                        precise float _6122 = mad(_6114, _6104, _6097);
                        precise float _6123 = mad(_6114, _6107, _6101);
                        precise float _6124 = mad(_5710, _6115, _5777);
                        precise float _6126 = abs(_6117);
                        precise float _6127 = abs(_6119);
                        uint _6129 = asuint(_6126);
                        uint _6130 = asuint(_6127);
                        precise float _6136 = (((_6129 | _6130) & 2147483647u) == 0u) ? asfloat(_6129 & _6130) : max(_6126, _6127);
                        uint _6137 = asuint(_6136);
                        uint _6158;
                        if (_5609)
                        {
                            precise float _6138 = (-0.5f) + _6124;
                            precise float _6140 = (-0.4000000059604644775390625f) + abs(_6138);
                            precise float _6145 = ((asuint(_6140) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6140);
                            precise float _6146 = 5.000000476837158203125f * _6145;
                            precise float _6148 = (_6145 == 0.0f) ? 0.0f : _6146;
                            uint _6149 = asuint(_6148);
                            _6158 = asuint((((_6149 | _6137) & 2147483647u) == 0u) ? asfloat(_6149 & _6137) : max(_6148, _6136));
                        }
                        else
                        {
                            _6158 = _6137;
                        }
                        uint _6172;
                        if (_5614 > asfloat(_6158))
                        {
                            uint _6161 = 1324u + _294;
                            _6172 = (asuint(asfloat(heap_bab(_284).Load<uint>(((_6161) >> 2u) * 4 + 0))) == 1065353216u) ? 9u : 8u;
                        }
                        else
                        {
                            _6172 = 8u;
                        }
                        precise float _6173 = mad(_5724, _6108, _5792);
                        precise float _6175 = mad(_5725, _6110, _5793);
                        precise float _6177 = mad(_5726, _6115, _5794);
                        precise float _6179 = abs(_6173);
                        precise float _6180 = abs(_6175);
                        uint _6182 = asuint(_6179);
                        uint _6183 = asuint(_6180);
                        precise float _6189 = (((_6182 | _6183) & 2147483647u) == 0u) ? asfloat(_6182 & _6183) : max(_6179, _6180);
                        uint _6190 = asuint(_6189);
                        uint _6211;
                        if (_5609)
                        {
                            precise float _6191 = (-0.5f) + _6177;
                            precise float _6193 = (-0.4000000059604644775390625f) + abs(_6191);
                            precise float _6198 = ((asuint(_6193) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6193);
                            precise float _6199 = 5.000000476837158203125f * _6198;
                            precise float _6201 = (_6198 == 0.0f) ? 0.0f : _6199;
                            uint _6202 = asuint(_6201);
                            _6211 = asuint((((_6202 | _6190) & 2147483647u) == 0u) ? asfloat(_6202 & _6190) : max(_6201, _6189));
                        }
                        else
                        {
                            _6211 = _6190;
                        }
                        uint _6215 = (_5614 > asfloat(_6211)) ? (2u | _6172) : _6172;
                        precise float _6216 = mad(_5740, _6108, _5809);
                        precise float _6218 = mad(_5741, _6110, _5810);
                        precise float _6220 = mad(_5742, _6115, _5811);
                        precise float _6222 = abs(_6216);
                        precise float _6223 = abs(_6218);
                        uint _6225 = asuint(_6222);
                        uint _6226 = asuint(_6223);
                        precise float _6232 = (((_6225 | _6226) & 2147483647u) == 0u) ? asfloat(_6225 & _6226) : max(_6222, _6223);
                        uint _6233 = asuint(_6232);
                        uint _6254;
                        if (_5609)
                        {
                            precise float _6234 = (-0.5f) + _6220;
                            precise float _6236 = (-0.4000000059604644775390625f) + abs(_6234);
                            precise float _6241 = ((asuint(_6236) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6236);
                            precise float _6242 = 5.000000476837158203125f * _6241;
                            precise float _6244 = (_6241 == 0.0f) ? 0.0f : _6242;
                            uint _6245 = asuint(_6244);
                            _6254 = asuint((((_6245 | _6233) & 2147483647u) == 0u) ? asfloat(_6245 & _6233) : max(_6244, _6232));
                        }
                        else
                        {
                            _6254 = _6233;
                        }
                        precise float _6259 = mad(_5756, _6108, _5825);
                        precise float _6261 = mad(_5757, _6110, _5826);
                        precise float _6263 = mad(_5758, _6115, _5827);
                        precise float _6265 = abs(_6259);
                        precise float _6266 = abs(_6261);
                        uint _6268 = asuint(_6265);
                        uint _6269 = asuint(_6266);
                        precise float _6275 = (((_6268 | _6269) & 2147483647u) == 0u) ? asfloat(_6268 & _6269) : max(_6265, _6266);
                        uint _6276 = asuint(_6275);
                        uint _6297;
                        if (_5609)
                        {
                            precise float _6277 = (-0.5f) + _6263;
                            precise float _6279 = (-0.4000000059604644775390625f) + abs(_6277);
                            precise float _6284 = ((asuint(_6279) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6279);
                            precise float _6285 = 5.000000476837158203125f * _6284;
                            precise float _6287 = (_6284 == 0.0f) ? 0.0f : _6285;
                            uint _6288 = asuint(_6287);
                            _6297 = asuint((((_6288 | _6276) & 2147483647u) == 0u) ? asfloat(_6288 & _6276) : max(_6287, _6275));
                        }
                        else
                        {
                            _6297 = _6276;
                        }
                        uint _6298 = firstbitlow((_5614 > asfloat(_6254)) ? (4u | _6215) : _6215);
                        bool _6299 = 1u == _6298;
                        bool _6300 = 2u == _6298;
                        bool _6301 = 3u == _6298;
                        precise float _6308 = 0.5f + float(int(_6298));
                        precise float _6312 = mad(_5708, _6121, _5773);
                        precise float _6314 = mad(_5709, _6122, _5775);
                        precise float _6317 = _6308 + asfloat(_6301 ? asuint(_6261) : (_6300 ? asuint(_6218) : (_6299 ? asuint(_6175) : asuint(_6119))));
                        precise float _6319 = mad(_5710, _6123, _5777);
                        precise float _6322 = 0.5f + asfloat(_6301 ? asuint(_6259) : (_6300 ? asuint(_6216) : (_6299 ? asuint(_6173) : asuint(_6117))));
                        precise float _6323 = abs(_6312);
                        precise float _6324 = abs(_6314);
                        uint _6326 = asuint(_6323);
                        uint _6327 = asuint(_6324);
                        precise float _6333 = (((_6326 | _6327) & 2147483647u) == 0u) ? asfloat(_6326 & _6327) : max(_6323, _6324);
                        uint _6334 = asuint(_6333);
                        precise float _6335 = 0.25f * _6317;
                        precise float _6337 = (_6317 == 0.0f) ? 0.0f : _6335;
                        uint _6358;
                        if (_5609)
                        {
                            precise float _6338 = (-0.5f) + _6319;
                            precise float _6340 = (-0.4000000059604644775390625f) + abs(_6338);
                            precise float _6345 = ((asuint(_6340) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6340);
                            precise float _6346 = 5.000000476837158203125f * _6345;
                            precise float _6348 = (_6345 == 0.0f) ? 0.0f : _6346;
                            uint _6349 = asuint(_6348);
                            _6358 = asuint((((_6349 | _6334) & 2147483647u) == 0u) ? asfloat(_6349 & _6334) : max(_6348, _6333));
                        }
                        else
                        {
                            _6358 = _6334;
                        }
                        uint _6372;
                        if (_5614 > asfloat(_6358))
                        {
                            uint _6361 = 1324u + _294;
                            _6372 = (asuint(asfloat(heap_bab(_284).Load<uint>(((_6361) >> 2u) * 4 + 0))) == 1065353216u) ? 9u : 8u;
                        }
                        else
                        {
                            _6372 = 8u;
                        }
                        precise float _6373 = mad(_5724, _6121, _5792);
                        precise float _6375 = mad(_5725, _6122, _5793);
                        precise float _6377 = mad(_5726, _6123, _5794);
                        precise float _6379 = abs(_6373);
                        precise float _6380 = abs(_6375);
                        uint _6382 = asuint(_6379);
                        uint _6383 = asuint(_6380);
                        precise float _6389 = (((_6382 | _6383) & 2147483647u) == 0u) ? asfloat(_6382 & _6383) : max(_6379, _6380);
                        uint _6390 = asuint(_6389);
                        uint _6411;
                        if (_5609)
                        {
                            precise float _6391 = (-0.5f) + _6377;
                            precise float _6393 = (-0.4000000059604644775390625f) + abs(_6391);
                            precise float _6398 = ((asuint(_6393) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6393);
                            precise float _6399 = 5.000000476837158203125f * _6398;
                            precise float _6401 = (_6398 == 0.0f) ? 0.0f : _6399;
                            uint _6402 = asuint(_6401);
                            _6411 = asuint((((_6402 | _6390) & 2147483647u) == 0u) ? asfloat(_6402 & _6390) : max(_6401, _6389));
                        }
                        else
                        {
                            _6411 = _6390;
                        }
                        uint _6415 = (_5614 > asfloat(_6411)) ? (2u | _6372) : _6372;
                        precise float _6416 = mad(_5740, _6121, _5809);
                        precise float _6418 = mad(_5741, _6122, _5810);
                        precise float _6420 = mad(_5742, _6123, _5811);
                        precise float _6422 = abs(_6416);
                        precise float _6423 = abs(_6418);
                        uint _6425 = asuint(_6422);
                        uint _6426 = asuint(_6423);
                        precise float _6432 = (((_6425 | _6426) & 2147483647u) == 0u) ? asfloat(_6425 & _6426) : max(_6422, _6423);
                        uint _6433 = asuint(_6432);
                        uint _6454;
                        if (_5609)
                        {
                            precise float _6434 = (-0.5f) + _6420;
                            precise float _6436 = (-0.4000000059604644775390625f) + abs(_6434);
                            precise float _6441 = ((asuint(_6436) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6436);
                            precise float _6442 = 5.000000476837158203125f * _6441;
                            precise float _6444 = (_6441 == 0.0f) ? 0.0f : _6442;
                            uint _6445 = asuint(_6444);
                            _6454 = asuint((((_6445 | _6433) & 2147483647u) == 0u) ? asfloat(_6445 & _6433) : max(_6444, _6432));
                        }
                        else
                        {
                            _6454 = _6433;
                        }
                        precise float _6458 = asfloat(_6301 ? asuint(_6263) : (_6300 ? asuint(_6220) : (_6299 ? asuint(_6177) : asuint(_6124))));
                        bool _6459 = 1.0f < _6458;
                        bool _6461 = 0.0f > _6458;
                        uint _6462 = firstbitlow((_5614 > asfloat(_6454)) ? (4u | _6415) : _6415);
                        bool _6463 = 1u == _6462;
                        bool _6464 = 2u == _6462;
                        bool _6465 = 3u == _6462;
                        precise float _6476 = 0.5f + float(int(_6462));
                        uint _6481 = _6465 ? asuint(mad(_5756, _6121, _5825)) : (_6464 ? asuint(_6416) : (_6463 ? asuint(_6373) : asuint(_6312)));
                        precise float _6483 = _6476 + asfloat(_6465 ? asuint(mad(_5757, _6122, _5826)) : (_6464 ? asuint(_6418) : (_6463 ? asuint(_6375) : asuint(_6314))));
                        uint _6484 = _6465 ? asuint(mad(_5758, _6123, _5827)) : (_6464 ? asuint(_6420) : (_6463 ? asuint(_6377) : asuint(_6319)));
                        precise float _6486 = 0.5f + asfloat(_6481);
                        precise float _6487 = 0.25f * _6483;
                        precise float _6489 = (_6483 == 0.0f) ? 0.0f : _6487;
                        bool _6491 = _6461 ? false : (!_6459);
                        uint _11759;
                        uint _11760;
                        uint _11761;
                        uint _11762;
                        uint _11763;
                        uint _11764;
                        uint _11765;
                        uint _11766;
                        uint _11767;
                        uint _11768;
                        uint _11769;
                        uint _11770;
                        if (4294967295u == (_6491 ? (((abs(asfloat(_6491 ? (_6301 ? _6297 : (_6491 ? (_6300 ? _6254 : (_6491 ? (_6299 ? _6211 : _6158) : _6481)) : _6481)) : _6481)) <= 0.5f) && (_6461 ? false : (_6459 ? false : true))) ? 4294967295u : 0u) : 0u))
                        {
                            uint _6549;
                            uint _6550;
                            uint _6551;
                            if (heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1600u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp6, float2(_6043, _6047), 0.0f).x < asfloat(_6039))
                            {
                                precise float4 _6541 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1344u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp0, float2(_6043, _6047), 0.0f);
                                _6549 = asuint(_6541.x);
                                _6550 = asuint(_6541.y);
                                _6551 = asuint(_6541.z);
                            }
                            else
                            {
                                _6549 = 1065353216u;
                                _6550 = 1065353216u;
                                _6551 = 1065353216u;
                            }
                            precise float _6552 = (-1.0f) + _5842;
                            bool _6554 = 1.0f < _6552;
                            uint _6564 = min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 640u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT);
                            uint _6575 = asuint(heap_tex2d(_6564).SampleCmpLevelZero(samp7, float2(_6322, _6337), _6458).xxxx.x);
                            bool _6576 = _6298 == _6462;
                            uint _6627;
                            uint _6628;
                            uint _6629;
                            uint _6630;
                            uint _6631;
                            uint _6632;
                            if (_6576)
                            {
                                uint _6613;
                                uint _6614;
                                uint _6615;
                                uint _6616;
                                uint _6617;
                                if (_6554)
                                {
                                    bool _11606;
                                    uint _6577 = 0u;
                                    uint _6579 = 1065353216u;
                                    uint _6581 = _6575;
                                    uint _6580;
                                    uint _6582;
                                    uint _6588;
                                    uint _6600;
                                    uint _6602;
                                    bool _6611;
                                    for (;;)
                                    {
                                        precise float _6583 = 1.0f / _6552;
                                        precise float _6584 = _6483 - _6317;
                                        precise float _6585 = _6486 - _6322;
                                        precise float _6587 = asfloat(_6484) - _6458;
                                        _6588 = asuint(_6587);
                                        precise float _6589 = 0.25f * _6584;
                                        precise float _6592 = asfloat(_6579);
                                        precise float _6593 = _6592 * _6583;
                                        precise float _6597 = ((_6592 == 0.0f) || (_6583 == 0.0f)) ? 0.0f : _6593;
                                        precise float _6598 = 1.0f + _6592;
                                        _6580 = asuint(_6598);
                                        precise float _6599 = mad(_6597, _6585, _6322);
                                        _6600 = asuint(_6599);
                                        precise float _6601 = mad((_6584 == 0.0f) ? 0.0f : _6589, _6597, _6337);
                                        _6602 = asuint(_6601);
                                        precise float _6610 = heap_tex2d(_6564).SampleCmpLevelZero(samp7, float2(_6599, _6601), mad(_6597, _6587, _6458)).xxxx.x + asfloat(_6581);
                                        _6582 = asuint(_6610);
                                        _6611 = _6598 >= _6552;
                                        if (_6611)
                                        {
                                            _11606 = false;
                                            break;
                                        }
                                        else
                                        {
                                            uint _6578 = _6577 + 1u;
                                            if (_6578 < 4096u)
                                            {
                                                _6577 = _6578;
                                                _6579 = _6580;
                                                _6581 = _6582;
                                                continue;
                                            }
                                            else
                                            {
                                                _11606 = true;
                                                break;
                                            }
                                        }
                                    }
                                    if (_11606)
                                    {
                                        _11600 = false;
                                        _11620 = _800;
                                        _11622 = _800;
                                        _11624 = _800;
                                        _11626 = _800;
                                        _11628 = _800;
                                        _11630 = _800;
                                        _11632 = _800;
                                        _11634 = _800;
                                        _11636 = _800;
                                        _11638 = _800;
                                        _11640 = _800;
                                        _11642 = _800;
                                        _11644 = _800;
                                        _11646 = _800;
                                        _11648 = _800;
                                        _11650 = _800;
                                        _11652 = _800;
                                        _11654 = _800;
                                        _11656 = _800;
                                        _11658 = _800;
                                        _11660 = _800;
                                        _11662 = _800;
                                        _11664 = _800;
                                        break;
                                    }
                                    _6613 = _6602;
                                    _6614 = _6600;
                                    _6615 = _6588;
                                    _6616 = _6580;
                                    _6617 = _6582;
                                }
                                else
                                {
                                    _6613 = _5776;
                                    _6614 = _5778;
                                    _6615 = _6109;
                                    _6616 = _6106;
                                    _6617 = _6575;
                                }
                                precise float _6625 = heap_tex2d(_6564).SampleCmpLevelZero(samp7, float2(_6486, _6489), asfloat(_6484)).xxxx.x + asfloat(_6617);
                                _6627 = asuint(_6625);
                                _6628 = _6613;
                                _6629 = _6614;
                                _6630 = _6615;
                                _6631 = _6616;
                                _6632 = _6617;
                            }
                            else
                            {
                                _6627 = _5774;
                                _6628 = _5776;
                                _6629 = _5778;
                                _6630 = _6109;
                                _6631 = _6106;
                                _6632 = _6575;
                            }
                            uint _6862;
                            uint _6863;
                            uint _6864;
                            if (_6576)
                            {
                                _6862 = _6627;
                                _6863 = _6632;
                                _6864 = _6039;
                            }
                            else
                            {
                                uint _6851;
                                uint _6852;
                                if (_6554)
                                {
                                    uint _6636;
                                    uint _6638;
                                    uint _6846;
                                    bool _11608;
                                    uint _6633 = 0u;
                                    uint _6635 = _6632;
                                    uint _6637 = 1065353216u;
                                    precise float _6646;
                                    precise float _6666;
                                    precise float _6667;
                                    precise float _6668;
                                    uint _6671;
                                    uint _6674;
                                    precise float _6676;
                                    uint _6677;
                                    precise float _6688;
                                    uint _6689;
                                    for (;;)
                                    {
                                        precise float _6640 = asfloat(_6631) - _1186;
                                        precise float _6641 = 1.0f / _6552;
                                        precise float _6642 = _6640 * _6054;
                                        precise float _6645 = ((_6640 == 0.0f) || _6066) ? 0.0f : _6642;
                                        _6646 = asfloat(_6637);
                                        precise float _6647 = _6646 * _6641;
                                        precise float _6651 = ((_6646 == 0.0f) || (_6641 == 0.0f)) ? 0.0f : _6647;
                                        precise float _6652 = _6102 * _6645;
                                        bool _6654 = _6645 == 0.0f;
                                        precise float _6657 = _6104 * _6645;
                                        precise float _6661 = _6107 * _6645;
                                        _6666 = mad(_6651, ((_6102 == 0.0f) || _6654) ? 0.0f : _6652, asfloat(_6630));
                                        _6667 = mad(_6651, ((_6104 == 0.0f) || _6654) ? 0.0f : _6657, _6110);
                                        _6668 = mad(_6651, ((_6107 == 0.0f) || _6654) ? 0.0f : _6661, _6115);
                                        precise float _6670 = mad(_5708, _6666, asfloat(_6627));
                                        _6671 = asuint(_6670);
                                        precise float _6673 = mad(_5709, _6667, asfloat(_6628));
                                        _6674 = asuint(_6673);
                                        _6676 = mad(_5710, _6668, asfloat(_6629));
                                        _6677 = asuint(_6676);
                                        precise float _6678 = abs(_6670);
                                        precise float _6679 = abs(_6673);
                                        uint _6681 = asuint(_6678);
                                        uint _6682 = asuint(_6679);
                                        _6688 = (((_6681 | _6682) & 2147483647u) == 0u) ? asfloat(_6681 & _6682) : max(_6678, _6679);
                                        _6689 = asuint(_6688);
                                        uint _6710;
                                        if (_5609)
                                        {
                                            precise float _6690 = (-0.5f) + _6676;
                                            precise float _6692 = (-0.4000000059604644775390625f) + abs(_6690);
                                            precise float _6697 = ((asuint(_6692) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6692);
                                            precise float _6698 = 5.000000476837158203125f * _6697;
                                            precise float _6700 = (_6697 == 0.0f) ? 0.0f : _6698;
                                            uint _6701 = asuint(_6700);
                                            _6710 = asuint((((_6701 | _6689) & 2147483647u) == 0u) ? asfloat(_6701 & _6689) : max(_6700, _6688));
                                        }
                                        else
                                        {
                                            _6710 = _6689;
                                        }
                                        uint _6724;
                                        if (_5614 > asfloat(_6710))
                                        {
                                            uint _6713 = 1324u + _294;
                                            _6724 = (asuint(asfloat(heap_bab(_284).Load<uint>(((_6713) >> 2u) * 4 + 0))) == 1065353216u) ? 9u : 8u;
                                        }
                                        else
                                        {
                                            _6724 = 8u;
                                        }
                                        precise float _6725 = mad(_5724, _6666, _5792);
                                        precise float _6727 = mad(_5725, _6667, _5793);
                                        precise float _6729 = mad(_5726, _6668, _5794);
                                        precise float _6731 = abs(_6725);
                                        precise float _6732 = abs(_6727);
                                        uint _6734 = asuint(_6731);
                                        uint _6735 = asuint(_6732);
                                        precise float _6741 = (((_6734 | _6735) & 2147483647u) == 0u) ? asfloat(_6734 & _6735) : max(_6731, _6732);
                                        uint _6742 = asuint(_6741);
                                        uint _6763;
                                        if (_5609)
                                        {
                                            precise float _6743 = (-0.5f) + _6729;
                                            precise float _6745 = (-0.4000000059604644775390625f) + abs(_6743);
                                            precise float _6750 = ((asuint(_6745) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6745);
                                            precise float _6751 = 5.000000476837158203125f * _6750;
                                            precise float _6753 = (_6750 == 0.0f) ? 0.0f : _6751;
                                            uint _6754 = asuint(_6753);
                                            _6763 = asuint((((_6754 | _6742) & 2147483647u) == 0u) ? asfloat(_6754 & _6742) : max(_6753, _6741));
                                        }
                                        else
                                        {
                                            _6763 = _6742;
                                        }
                                        uint _6767 = (_5614 > asfloat(_6763)) ? (2u | _6724) : _6724;
                                        precise float _6768 = mad(_5740, _6666, _5809);
                                        precise float _6770 = mad(_5741, _6667, _5810);
                                        precise float _6772 = mad(_5742, _6668, _5811);
                                        precise float _6774 = abs(_6768);
                                        precise float _6775 = abs(_6770);
                                        uint _6777 = asuint(_6774);
                                        uint _6778 = asuint(_6775);
                                        precise float _6784 = (((_6777 | _6778) & 2147483647u) == 0u) ? asfloat(_6777 & _6778) : max(_6774, _6775);
                                        uint _6785 = asuint(_6784);
                                        uint _6806;
                                        if (_5609)
                                        {
                                            precise float _6786 = (-0.5f) + _6772;
                                            precise float _6788 = (-0.4000000059604644775390625f) + abs(_6786);
                                            precise float _6793 = ((asuint(_6788) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _6788);
                                            precise float _6794 = 5.000000476837158203125f * _6793;
                                            precise float _6796 = (_6793 == 0.0f) ? 0.0f : _6794;
                                            uint _6797 = asuint(_6796);
                                            _6806 = asuint((((_6797 | _6785) & 2147483647u) == 0u) ? asfloat(_6797 & _6785) : max(_6796, _6784));
                                        }
                                        else
                                        {
                                            _6806 = _6785;
                                        }
                                        precise float _6811 = 1.0f + _6646;
                                        _6638 = asuint(_6811);
                                        uint _6812 = firstbitlow((_5614 > asfloat(_6806)) ? (4u | _6767) : _6767);
                                        bool _6813 = 1u == _6812;
                                        bool _6814 = 2u == _6812;
                                        bool _6815 = 3u == _6812;
                                        precise float _6826 = 0.5f + float(int(_6812));
                                        precise float _6833 = _6826 + asfloat(_6815 ? asuint(mad(_5757, _6667, _5826)) : (_6814 ? asuint(_6770) : (_6813 ? asuint(_6727) : _6674)));
                                        precise float _6836 = 0.5f + asfloat(_6815 ? asuint(mad(_5756, _6666, _5825)) : (_6814 ? asuint(_6768) : (_6813 ? asuint(_6725) : _6671)));
                                        precise float _6837 = 0.25f * _6833;
                                        precise float4 _6844 = heap_tex2d(_6564).SampleCmpLevelZero(samp7, float2(_6836, (_6833 == 0.0f) ? 0.0f : _6837), asfloat(_6815 ? asuint(mad(_5758, _6668, _5827)) : (_6814 ? asuint(_6772) : (_6813 ? asuint(_6729) : _6677)))).xxxx;
                                        precise float _6845 = _6844.x;
                                        _6846 = asuint(_6845);
                                        precise float _6848 = _6845 + asfloat(_6635);
                                        _6636 = asuint(_6848);
                                        if (_6811 >= _6552)
                                        {
                                            _11608 = false;
                                            break;
                                        }
                                        else
                                        {
                                            uint _6634 = _6633 + 1u;
                                            if (_6634 < 4096u)
                                            {
                                                _6633 = _6634;
                                                _6635 = _6636;
                                                _6637 = _6638;
                                                continue;
                                            }
                                            else
                                            {
                                                _11608 = true;
                                                break;
                                            }
                                        }
                                    }
                                    if (_11608)
                                    {
                                        _11600 = false;
                                        _11620 = _800;
                                        _11622 = _800;
                                        _11624 = _800;
                                        _11626 = _800;
                                        _11628 = _800;
                                        _11630 = _800;
                                        _11632 = _800;
                                        _11634 = _800;
                                        _11636 = _800;
                                        _11638 = _800;
                                        _11640 = _800;
                                        _11642 = _800;
                                        _11644 = _800;
                                        _11646 = _800;
                                        _11648 = _800;
                                        _11650 = _800;
                                        _11652 = _800;
                                        _11654 = _800;
                                        _11656 = _800;
                                        _11658 = _800;
                                        _11660 = _800;
                                        _11662 = _800;
                                        _11664 = _800;
                                        break;
                                    }
                                    _6851 = _6636;
                                    _6852 = _6846;
                                }
                                else
                                {
                                    _6851 = _6632;
                                    _6852 = _6039;
                                }
                                precise float _6860 = heap_tex2d(_6564).SampleCmpLevelZero(samp7, float2(_6486, _6489), asfloat(_6484)).xxxx.x + asfloat(_6851);
                                _6862 = asuint(_6860);
                                _6863 = _6851;
                                _6864 = _6852;
                            }
                            precise float _6865 = asfloat(_6862);
                            precise float _6866 = _6865 * _6054;
                            precise float _6869 = ((_6865 == 0.0f) || _6066) ? 0.0f : _6866;
                            precise float _6870 = asfloat(_6549);
                            precise float _6871 = _6869 * _6870;
                            bool _6872 = _6869 == 0.0f;
                            uint _6876 = asuint((_6872 || (_6870 == 0.0f)) ? 0.0f : _6871);
                            precise float _6877 = asfloat(_6550);
                            precise float _6878 = _6869 * _6877;
                            uint _6882 = asuint((_6872 || (_6877 == 0.0f)) ? 0.0f : _6878);
                            precise float _6883 = asfloat(_6551);
                            precise float _6884 = _6869 * _6883;
                            uint _6888 = asuint((_6872 || (_6883 == 0.0f)) ? 0.0f : _6884);
                            _11759 = _6876;
                            _11760 = _6882;
                            _11761 = _6888;
                            _11762 = _6882;
                            _11763 = _6876;
                            _11764 = _6888;
                            _11765 = _6631;
                            _11766 = _6103;
                            _11767 = _6116;
                            _11768 = _6863;
                            _11769 = asuint(_6552);
                            _11770 = _6864;
                        }
                        else
                        {
                            _11759 = _4977;
                            _11760 = _4977;
                            _11761 = _4977;
                            _11762 = _4977;
                            _11763 = _4977;
                            _11764 = _4977;
                            _11765 = _6106;
                            _11766 = _6103;
                            _11767 = _6116;
                            _11768 = _6044;
                            _11769 = _6048;
                            _11770 = _6039;
                        }
                        _6896 = _11759;
                        _6897 = _11760;
                        _6898 = _11761;
                        _6899 = _11762;
                        _6900 = _11763;
                        _6901 = _11764;
                        _6902 = _11765;
                        _6903 = _11766;
                        _6904 = _11767;
                        _6905 = _11768;
                        _6906 = _11769;
                        _6907 = _11770;
                    }
                    else
                    {
                        _6896 = _5884;
                        _6897 = _6036;
                        _6898 = _6038;
                        _6899 = asuint(_5842);
                        _6900 = _5774;
                        _6901 = _5776;
                        _6902 = _5938;
                        _6903 = _6024;
                        _6904 = _5981;
                        _6905 = _6044;
                        _6906 = _6048;
                        _6907 = _6039;
                    }
                    uint _11739;
                    uint _11742;
                    uint _11745;
                    uint _11748;
                    uint _11751;
                    uint _11754;
                    if (_6049)
                    {
                        _11739 = _6896;
                        _11742 = _6897;
                        _11745 = _6898;
                        _11748 = _6899;
                        _11751 = _6900;
                        _11754 = _6901;
                    }
                    else
                    {
                        precise float _6908 = asfloat(_6907);
                        bool _6909 = 0.0f > _6908;
                        bool _6910 = 1.0f < _6908;
                        bool _6912 = _6910 ? false : (!_6909);
                        uint _11738;
                        uint _11741;
                        uint _11744;
                        uint _11747;
                        uint _11750;
                        uint _11753;
                        if (4294967295u == (_6912 ? (((abs(asfloat(_6912 ? (_6028 ? _6903 : (_6912 ? (_6027 ? _6904 : (_6912 ? (_6026 ? _6902 : _6896) : _6896)) : _6896)) : _6896)) <= 0.5f) && (_6910 ? false : (_6909 ? false : true))) ? 4294967295u : 0u) : 0u))
                        {
                            precise float _6942 = asfloat(_6905);
                            precise float _6943 = asfloat(_6906);
                            precise float4 _6945 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2144u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp6, float2(_6942, _6943), 0.0f);
                            uint _7032;
                            uint _7033;
                            uint _7034;
                            if (_6908 <= _6945.y)
                            {
                                uint _6988;
                                uint _6989;
                                uint _6990;
                                if (heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1600u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp6, float2(_6942, _6943), 0.0f).x < _6908)
                                {
                                    precise float4 _6980 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1344u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp0, float2(_6942, _6943), 0.0f);
                                    _6988 = asuint(_6980.x);
                                    _6989 = asuint(_6980.y);
                                    _6990 = asuint(_6980.z);
                                }
                                else
                                {
                                    _6988 = 1065353216u;
                                    _6989 = 1065353216u;
                                    _6990 = 1065353216u;
                                }
                                uint _11756;
                                uint _11757;
                                uint _11758;
                                if (_6908 >= _6945.x)
                                {
                                    precise float4 _7008 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 640u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleCmpLevelZero(samp7, float2(_6942, _6943), _6908).xxxx;
                                    precise float _7009 = _7008.x;
                                    precise float _7010 = asfloat(_6988);
                                    precise float _7011 = _7009 * _7010;
                                    bool _7012 = _7009 == 0.0f;
                                    precise float _7017 = asfloat(_6989);
                                    precise float _7018 = _7009 * _7017;
                                    precise float _7023 = asfloat(_6990);
                                    precise float _7024 = _7009 * _7023;
                                    _11756 = asuint((_7012 || (_7010 == 0.0f)) ? 0.0f : _7011);
                                    _11757 = asuint((_7012 || (_7017 == 0.0f)) ? 0.0f : _7018);
                                    _11758 = asuint((_7012 || (_7023 == 0.0f)) ? 0.0f : _7024);
                                }
                                else
                                {
                                    _11756 = _6988;
                                    _11757 = _6989;
                                    _11758 = _6990;
                                }
                                _7032 = _11756;
                                _7033 = _11757;
                                _7034 = _11758;
                            }
                            else
                            {
                                _7032 = 0u;
                                _7033 = 0u;
                                _7034 = 0u;
                            }
                            _11738 = _7032;
                            _11741 = _7033;
                            _11744 = _7034;
                            _11747 = _7033;
                            _11750 = _7032;
                            _11753 = _7034;
                        }
                        else
                        {
                            _11738 = _4977;
                            _11741 = _4977;
                            _11744 = _4977;
                            _11747 = _4977;
                            _11750 = _4977;
                            _11753 = _4977;
                        }
                        _11739 = _11738;
                        _11742 = _11741;
                        _11745 = _11744;
                        _11748 = _11747;
                        _11751 = _11750;
                        _11754 = _11753;
                    }
                    _11740 = _11739;
                    _11743 = _11742;
                    _11746 = _11745;
                    _11749 = _11748;
                    _11752 = _11751;
                    _11755 = _11754;
                }
                else
                {
                    _11740 = 1065353216u;
                    _11743 = 1065353216u;
                    _11746 = 1065353216u;
                    _11749 = _4977;
                    _11752 = _4977;
                    _11755 = _4977;
                }
                _7041 = _11740;
                _7042 = _11743;
                _7043 = _11746;
                _7044 = _11749;
                _7045 = _11752;
                _7046 = _11755;
            }
            precise float _7047 = 0.00012500000593718141317367553710938f * _1749;
            bool _7049 = _1749 == 0.0f;
            precise float _7052 = asfloat(_7044) - _5515;
            precise float _7054 = asfloat(_7045) - _5515;
            precise float _7056 = asfloat(_7046) - _5515;
            precise float _7057 = log2(_7049 ? 0.0f : _7047);
            precise float _7058 = mad(_1316, _7052, _5515);
            uint _7059 = 1024u + _760;
            precise float _7067 = asfloat(heap_bab(_750).Load<uint>(((_7059) >> 2u) * 4 + 0));
            uint _7068 = 1028u + _760;
            uint _7085 = asuint(asfloat(table_lists.Load<uint>((((((_113 + 192u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
            bool _7087 = (_7085 >> 31u) != 0u;
            uint _7090 = min((_7087 ? HEAP_VIEW_SLOT : _7085), NULL_SLOT);
            uint _7100 = _7087 ? (_7085 << 4u) : asuint(asfloat(view_shifts.Load<uint>((((min(_7085, 2097151u) << 2u)) >> 2u) * 4 + 0)));
            uint _7101 = 8u + _7100;
            precise float _7108 = asfloat(heap_bab(_7090).Load<uint>(((_7101) >> 2u) * 4 + 0));
            uint _7109 = 1996u + _760;
            uint _7118 = 2000u + _760;
            uint _7126 = 2004u + _760;
            precise float _7134 = asfloat(heap_bab(_750).Load<uint>(((_7126) >> 2u) * 4 + 0));
            precise float _7135 = 0.25f * _7057;
            precise float _7139 = mad(_7134, _3864, asfloat(heap_bab(_750).Load<uint>(((_7109) >> 2u) * 4 + 0)));
            precise float _7140 = mad(_7134, _3863, asfloat(heap_bab(_750).Load<uint>(((_7118) >> 2u) * 4 + 0)));
            precise float4 _7155 = heap_tex2darr(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 992u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp0, float3(_7139, _7140, 0.0f), 0.0f);
            precise float4 _7173 = heap_tex2darr(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1152u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp0, float3(_7139, _7140, 0.0f), 0.0f);
            precise float _7175 = _7173.x;
            precise float _7176 = _7173.y;
            precise float _7177 = _7173.z;
            uint _7187 = asuint(asfloat(table_lists.Load<uint>((((((_113 + 352u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
            bool _7189 = (_7187 >> 31u) != 0u;
            uint _7192 = min((_7189 ? HEAP_VIEW_SLOT : _7187), NULL_SLOT);
            uint _7202 = _7189 ? (_7187 << 4u) : asuint(asfloat(view_shifts.Load<uint>((((min(_7187, 2097151u) << 2u)) >> 2u) * 4 + 0)));
            uint _7203 = 144u + _7202;
            precise float _7210 = asfloat(heap_bab(_7192).Load<uint>(((_7203) >> 2u) * 4 + 0));
            uint _7211 = 148u + _7202;
            precise float _7219 = asfloat(heap_bab(_7192).Load<uint>(((_7211) >> 2u) * 4 + 0));
            uint _7220 = 152u + _7202;
            precise float _7228 = asfloat(heap_bab(_7192).Load<uint>(((_7220) >> 2u) * 4 + 0));
            uint _7229 = 156u + _7202;
            precise float _7237 = asfloat(heap_bab(_7192).Load<uint>(((_7229) >> 2u) * 4 + 0));
            precise float4 _7253 = heap_tex1d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2848u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp0, exp2((_7057 == 0.0f) ? 0.0f : _7135), 0.0f);
            precise float _7254 = _7253.x;
            precise float _7255 = _7253.y;
            precise float _7256 = _7253.z;
            uint _7260 = ((_135 + 1104u)) >> 2u;
            precise float4 _7273 = asfloat(heap_bab(_136).Load<uint4>(_7260 * 4 + 0));
            precise float _7274 = _7273.x;
            precise float _7275 = _7273.y;
            precise float _7276 = _7273.z;
            precise float4 _7285 = asfloat(uint4(_800, _800, _800, heap_bab(_136).Load<uint>(((((_135 + 2144u)) >> 2u) + 3u) * 4 + 0)));
            precise float _7286 = _7285.w;
            uint _7294 = asuint(asfloat(table_lists.Load<uint>(((((_112 >> 5u) << 2u)) >> 2u) * 4 + 0)));
            bool _7296 = (_7294 >> 31u) != 0u;
            uint _7299 = min((_7296 ? HEAP_VIEW_SLOT : _7294), NULL_SLOT);
            uint _7309 = _7296 ? (_7294 << 4u) : asuint(asfloat(view_shifts.Load<uint>((((min(_7294, 2097151u) << 2u)) >> 2u) * 4 + 0)));
            uint _7310 = 328u + _7309;
            uint _7319 = 332u + _7309;
            uint _7328 = 336u + _7309;
            precise float _7337 = asfloat(heap_bab(_7299).Load<uint>(((_7319) >> 2u) * 4 + 0)) + (-1.0f);
            precise float _7338 = asfloat(heap_bab(_7299).Load<uint>(((_7328) >> 2u) * 4 + 0)) + (-1.0f);
            precise float _7339 = asfloat(_4957);
            precise float _7340 = mad(_7337, _7339, 1.0f);
            precise float _7341 = mad(_7338, _7339, 1.0f);
            precise float _7342 = _7155.y - _7176;
            precise float _7343 = _7155.x - _7175;
            precise float _7344 = 0.886227548122406005859375f * _7176;
            precise float _7347 = (_7176 == 0.0f) ? 0.0f : _7344;
            precise float _7348 = _7155.z - _7177;
            precise float _7349 = _7286 * _1749;
            precise float _7353 = clamp(((_7286 == 0.0f) || _7049) ? 0.0f : _7349, 0.0f, 1.0f);
            precise float _7354 = 0.886227548122406005859375f * _7342;
            precise float _7356 = (_7342 == 0.0f) ? 0.0f : _7354;
            precise float _7357 = 0.886227548122406005859375f * _7175;
            precise float _7359 = (_7175 == 0.0f) ? 0.0f : _7357;
            precise float _7360 = _7108 * _7347;
            bool _7361 = _7108 == 0.0f;
            precise float _7365 = 0.886227548122406005859375f * _7343;
            precise float _7367 = (_7343 == 0.0f) ? 0.0f : _7365;
            precise float _7368 = 0.886227548122406005859375f * _7348;
            precise float _7370 = (_7348 == 0.0f) ? 0.0f : _7368;
            precise float _7371 = _7108 * _7356;
            precise float _7375 = _7108 * _7359;
            precise float _7379 = 0.886227548122406005859375f * _7177;
            precise float _7381 = (_7177 == 0.0f) ? 0.0f : _7379;
            precise float _7382 = _7108 * _7367;
            precise float _7386 = asfloat(heap_bab(_7299).Load<uint>(((_7310) >> 2u) * 4 + 0)) + (-1.0f);
            precise float _7387 = mad((_7361 || (_7356 == 0.0f)) ? 0.0f : _7371, _7353, (_7361 || (_7347 == 0.0f)) ? 0.0f : _7360);
            precise float _7388 = _7108 * _7370;
            precise float _7392 = _7108 * _7381;
            precise float _7396 = mad((_7361 || (_7367 == 0.0f)) ? 0.0f : _7382, _7353, (_7361 || (_7359 == 0.0f)) ? 0.0f : _7375);
            precise float _7397 = mad(_7386, _7339, 1.0f);
            precise float _7398 = _7387 * _4976;
            precise float _7401 = ((_7387 == 0.0f) || _5513) ? 0.0f : _7398;
            precise float _7404 = mad((_7361 || (_7370 == 0.0f)) ? 0.0f : _7388, _7353, (_7361 || (_7381 == 0.0f)) ? 0.0f : _7392);
            precise float _7405 = _7396 * _4976;
            precise float _7408 = ((_7396 == 0.0f) || _5513) ? 0.0f : _7405;
            uint _7410 = 240u + _7202;
            precise float _7417 = asfloat(heap_bab(_7192).Load<uint>(((_7410) >> 2u) * 4 + 0));
            precise float _7418 = _7401 * _7401;
            precise float _7419 = log2(mad(asfloat(heap_bab(_750).Load<uint>(((_7068) >> 2u) * 4 + 0)), _1739, 1.0f));
            precise float _7420 = _7404 * _4976;
            precise float _7423 = ((_7404 == 0.0f) || _5513) ? 0.0f : _7420;
            precise float _7425 = _7274 * _7397;
            bool _7427 = _7397 == 0.0f;
            precise float _7429 = ((_7274 == 0.0f) || _7427) ? 0.0f : _7425;
            precise float _7430 = _7276 * _7341;
            bool _7432 = _7341 == 0.0f;
            precise float _7434 = ((_7276 == 0.0f) || _7432) ? 0.0f : _7430;
            precise float _7436 = _7275 * _7340;
            bool _7438 = _7340 == 0.0f;
            precise float _7440 = ((_7275 == 0.0f) || _7438) ? 0.0f : _7436;
            precise float _7441 = _7429 * _7254;
            precise float _7445 = ((_7429 == 0.0f) || (_7254 == 0.0f)) ? 0.0f : _7441;
            precise float _7446 = _7434 * _7256;
            precise float _7450 = ((_7434 == 0.0f) || (_7256 == 0.0f)) ? 0.0f : _7446;
            precise float _7452 = _7440 * _7255;
            precise float _7456 = ((_7440 == 0.0f) || (_7255 == 0.0f)) ? 0.0f : _7452;
            precise float _7457 = _7067 * _7419;
            precise float _7461 = ((_7067 == 0.0f) || (_7419 == 0.0f)) ? 0.0f : _7457;
            precise float _7462 = mad(_1316, _7056, _5515);
            precise float _7463 = mad(_1316, _7054, _5515);
            precise float _7464 = sqrt(mad(_7423, _7423, mad(_7408, _7408, _7418)));
            precise float _7465 = _7237 * _7450;
            bool _7466 = _7237 == 0.0f;
            bool _7467 = _7450 == 0.0f;
            precise float _7469 = (_7466 || _7467) ? 0.0f : _7465;
            precise float _7470 = _7237 * _7456;
            bool _7471 = _7456 == 0.0f;
            precise float _7473 = (_7466 || _7471) ? 0.0f : _7470;
            precise float _7474 = _7237 * _7445;
            bool _7475 = _7445 == 0.0f;
            precise float _7477 = (_7466 || _7475) ? 0.0f : _7474;
            uint _7587;
            uint _7588;
            uint _7589;
            if (1.0f > _7461)
            {
                precise float _7483 = asfloat(heap_bab(_7090).Load<uint>(((_7100) >> 2u) * 4 + 0));
                uint _7484 = 1012u + _760;
                precise float _7495 = 1.0f / float(asuint(asfloat(heap_bab(_750).Load<uint>(((_7484) >> 2u) * 4 + 0))));
                precise float _7496 = _7461 - _7495;
                precise float _7498 = (-0.949999988079071044921875f) + _7461;
                precise float _7504 = 19.999996185302734375f * _7498;
                precise float _7508 = clamp((_7498 == 0.0f) ? 0.0f : _7504, 0.0f, 1.0f);
                precise float4 _7523 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2528u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp0, float3(_537, _520, ((asuint(_7496) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _7496)), 0.0f);
                precise float _7525 = _7523.x;
                precise float _7526 = _7523.y;
                precise float _7527 = _7523.z;
                precise float _7528 = 0.886227548122406005859375f * _7527;
                precise float _7530 = (_7527 == 0.0f) ? 0.0f : _7528;
                precise float _7532 = 0.886227548122406005859375f * _7526;
                precise float _7534 = (_7526 == 0.0f) ? 0.0f : _7532;
                precise float _7536 = 0.886227548122406005859375f * _7525;
                precise float _7538 = (_7525 == 0.0f) ? 0.0f : _7536;
                precise float _7543 = ((asuint(_7530) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _7530);
                precise float _7547 = ((asuint(_7534) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _7534);
                precise float _7551 = ((asuint(_7538) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _7538);
                precise float _7552 = (-0.0f) - _7483;
                precise float _7554 = _7483 * _7543;
                bool _7555 = _7483 == 0.0f;
                precise float _7560 = _7483 * _7547;
                precise float _7565 = _7483 * _7551;
                precise float _7569 = mad(mad(_7552, _7543, _7404), _7508, (_7555 || (_7543 == 0.0f)) ? 0.0f : _7554);
                precise float _7570 = mad(mad(_7552, _7547, _7387), _7508, (_7555 || (_7547 == 0.0f)) ? 0.0f : _7560);
                precise float _7571 = mad(mad(_7552, _7551, _7396), _7508, (_7555 || (_7551 == 0.0f)) ? 0.0f : _7565);
                precise float _7572 = _7569 * _4976;
                precise float _7577 = _7570 * _4976;
                precise float _7582 = _7571 * _4976;
                _7587 = asuint(((_7570 == 0.0f) || _5513) ? 0.0f : _7577);
                _7588 = asuint(((_7571 == 0.0f) || _5513) ? 0.0f : _7582);
                _7589 = asuint(((_7569 == 0.0f) || _5513) ? 0.0f : _7572);
            }
            else
            {
                _7587 = asuint(_7401);
                _7588 = asuint(_7408);
                _7589 = asuint(_7423);
            }
            bool _7591 = 0.0f < asfloat(_3512);
            precise float3 _7600 = asfloat(uint3(_800, _800, heap_bab(_136).Load<uint>(((((_135 + 2576u)) >> 2u) + 2u) * 4 + 0)));
            precise float _7601 = _7600.z;
            precise float _7602 = asfloat(_3849);
            precise float _7603 = _7601 * _7602;
            bool _7605 = _7602 == 0.0f;
            precise float _7607 = ((_7601 == 0.0f) || _7605) ? 0.0f : _7603;
            precise float _7608 = asfloat(_7587);
            precise float _7609 = _7607 * _7608;
            bool _7610 = _7607 == 0.0f;
            precise float _7613 = (_7610 || (_7608 == 0.0f)) ? 0.0f : _7609;
            precise float _7614 = asfloat(_7588);
            precise float _7615 = _7607 * _7614;
            precise float _7618 = (_7610 || (_7614 == 0.0f)) ? 0.0f : _7615;
            precise float _7619 = asfloat(_7589);
            precise float _7620 = _7607 * _7619;
            precise float _7623 = (_7610 || (_7619 == 0.0f)) ? 0.0f : _7620;
            precise float _7624 = _2134 * _7613;
            bool _7625 = _2134 == 0.0f;
            precise float _7629 = _2134 * _7618;
            precise float _7633 = _2134 * _7623;
            uint _7679;
            uint _7680;
            uint _7681;
            if (_7591)
            {
                precise float _7642 = asfloat(heap_bab(_136).Load<uint>((((_135 + 1008u)) >> 2u) * 4 + 0));
                precise float4 _7659 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 3104u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp2, float3(mad(_7642, _1748, 0.5f), mad(_7642, _1747, 0.5f), _1778), 0.0f);
                precise float _7661 = _7659.x;
                precise float _7662 = _7659.y;
                precise float _7663 = _7659.z;
                precise float _7664 = _7108 * _7661;
                precise float _7669 = _7108 * _7662;
                precise float _7674 = _7108 * _7663;
                _7679 = asuint((_7361 || (_7663 == 0.0f)) ? 0.0f : _7674);
                _7680 = asuint((_7361 || (_7662 == 0.0f)) ? 0.0f : _7669);
                _7681 = asuint((_7361 || (_7661 == 0.0f)) ? 0.0f : _7664);
            }
            else
            {
                _7679 = 0u;
                _7680 = 0u;
                _7681 = 0u;
            }
            precise float _7682 = asfloat(_1715);
            precise float _7683 = asfloat(_5286);
            precise float _7684 = asfloat(_5285);
            precise float _7691 = (((_1715 | _5286) & 2147483647u) == 0u) ? asfloat(_1715 & _5286) : max(_7682, _7683);
            uint _7693 = asuint(_7691);
            uint _7703 = ((_135 + 2368u)) >> 2u;
            uint2 _row13 = heap_bab(_136).Load<uint2>((_7703 + 2u) * 4 + 0);
            precise float4 _7711 = asfloat(uint4(_800, _800, _row13.x, _row13.y));
            precise float _7714 = mad(_7711.z, (((_7693 | _5285) & 2147483647u) == 0u) ? asfloat(_7693 & _5285) : max(_7691, _7684), -1.0f);
            precise float _7715 = _7714 * (-2.0f);
            precise float _7718 = clamp((_7714 == 0.0f) ? 0.0f : _7715, 0.0f, 1.0f);
            precise float _7719 = _7718 * _4970;
            precise float _7723 = ((_7718 == 0.0f) || (_4970 == 0.0f)) ? 0.0f : _7719;
            precise float _7726 = (-0.0f) - _7723;
            precise float _7727 = mad(_7726, _7723, 1.0f);
            precise float _7728 = log2(mad(_1453, _7723, mad(_7723, _7723, 1.0f)));
            precise float _7729 = 1.5f * _7728;
            precise float _7733 = 1.0f / exp2((_7728 == 0.0f) ? 0.0f : _7729);
            precise float _7734 = _7727 * _7733;
            precise float _7738 = ((_7727 == 0.0f) || (_7733 == 0.0f)) ? 0.0f : _7734;
            precise float _7739 = 0.079577468335628509521484375f * _7738;
            precise float _7741 = (_7738 == 0.0f) ? 0.0f : _7739;
            uint _7769;
            uint _7770;
            uint _7771;
            if (0.0f < _5001)
            {
                precise float _7743 = 0.3125f * _5007;
                precise float4 _7748 = heap_tex2d(_1494).SampleLevel(samp0, float2((_5007 == 0.0f) ? 0.0f : _7743, _1618), 0.0f);
                precise float _7750 = _7748.x;
                precise float _7751 = _7748.y;
                precise float _7752 = _7748.z;
                precise float _7753 = _7750 * _5001;
                bool _7755 = _5001 == 0.0f;
                precise float _7759 = _7751 * _5001;
                precise float _7764 = _7752 * _5001;
                _7769 = asuint(((_7752 == 0.0f) || _7755) ? 0.0f : _7764);
                _7770 = asuint(((_7751 == 0.0f) || _7755) ? 0.0f : _7759);
                _7771 = asuint(((_7750 == 0.0f) || _7755) ? 0.0f : _7753);
            }
            else
            {
                _7769 = 0u;
                _7770 = 0u;
                _7771 = 0u;
            }
            bool _7772 = 0.0f < _5013;
            precise float _7773 = 1.25f * _1778;
            precise float _7778 = _7772 ? clamp((_1778 == 0.0f) ? 0.0f : _7773, 0.0f, 1.0f) : _1778;
            precise float _7779 = _1646 * _5013;
            bool _7781 = _5013 == 0.0f;
            precise float _7785 = _1650 * _5013;
            precise float _7790 = _1654 * _5013;
            precise float _7795 = asfloat(_7771);
            precise float _7797 = _7772 ? mad(_7772 ? (((_1646 == 0.0f) || _7781) ? 0.0f : _7779) : _5001, _7778, _7795) : _7795;
            precise float _7798 = asfloat(_7770);
            precise float _7800 = _7772 ? mad(_7772 ? (((_1650 == 0.0f) || _7781) ? 0.0f : _7785) : _5007, _7778, _7798) : _7798;
            precise float _7801 = asfloat(_7769);
            precise float _7803 = _7772 ? mad(_7772 ? (((_1654 == 0.0f) || _7781) ? 0.0f : _7790) : _5013, _7778, _7801) : _7801;
            precise float _7804 = _7463 * _5524;
            bool _7805 = _7463 == 0.0f;
            bool _7806 = _5524 == 0.0f;
            precise float _7808 = (_7805 || _7806) ? 0.0f : _7804;
            precise float _7809 = _5524 + (-0.5f);
            precise float _7810 = _7809 * 2.0f;
            precise float _7811 = clamp(_7810, 0.0f, 1.0f);
            precise float _7812 = _7058 * _5524;
            bool _7813 = _7058 == 0.0f;
            precise float _7815 = (_7813 || _7806) ? 0.0f : _7812;
            precise float _7816 = _7602 * _1613;
            precise float _7819 = (_7605 || (_1613 == 0.0f)) ? 0.0f : _7816;
            precise float _7820 = _7808 * _7445;
            precise float _7823 = ((_7808 == 0.0f) || _7475) ? 0.0f : _7820;
            precise float _7824 = _7811 * _7797;
            bool _7825 = _7811 == 0.0f;
            precise float _7829 = _7815 * _7456;
            precise float _7832 = ((_7815 == 0.0f) || _7471) ? 0.0f : _7829;
            precise float _7833 = mad(_7811, _7797, _7741);
            precise float _7834 = mad(_7811, _7800, _7741);
            precise float _7835 = _7417 * _7823;
            bool _7836 = _7417 == 0.0f;
            precise float _7839 = (_7836 || (_7823 == 0.0f)) ? 0.0f : _7835;
            precise float _7840 = _7811 * _7800;
            precise float _7844 = _7811 * _7803;
            precise float _7848 = mad(_7811, _7803, _7741);
            precise float _7849 = _7819 * _7463;
            bool _7850 = _7819 == 0.0f;
            precise float _7852 = (_7850 || _7805) ? 0.0f : _7849;
            precise float _7853 = _7839 * _7833;
            precise float _7858 = _7819 * _7058;
            precise float _7860 = (_7850 || _7813) ? 0.0f : _7858;
            precise float _7861 = _7417 * _7832;
            precise float _7864 = (_7836 || (_7832 == 0.0f)) ? 0.0f : _7861;
            precise float _7865 = _7819 * _7462;
            bool _7866 = _7462 == 0.0f;
            precise float _7868 = (_7850 || _7866) ? 0.0f : _7865;
            precise float _7869 = _7852 * _7397;
            precise float _7872 = ((_7852 == 0.0f) || _7427) ? 0.0f : _7869;
            precise float _7873 = _7462 * _5524;
            precise float _7875 = (_7866 || _7806) ? 0.0f : _7873;
            precise float _7876 = _7860 * _7340;
            precise float _7879 = ((_7860 == 0.0f) || _7438) ? 0.0f : _7876;
            precise float _7880 = _7864 * _7834;
            precise float _7885 = _7868 * _7341;
            precise float _7888 = ((_7868 == 0.0f) || _7432) ? 0.0f : _7885;
            precise float _7889 = _7872 * _7464;
            bool _7891 = _7464 == 0.0f;
            precise float _7893 = ((_7872 == 0.0f) || _7891) ? 0.0f : _7889;
            precise float _7894 = _7875 * _7450;
            precise float _7897 = ((_7875 == 0.0f) || _7467) ? 0.0f : _7894;
            precise float _7898 = 1.0f - _5524;
            precise float _7899 = _7879 * _7464;
            precise float _7902 = ((_7879 == 0.0f) || _7891) ? 0.0f : _7899;
            precise float _7903 = _7888 * _7464;
            precise float _7906 = ((_7888 == 0.0f) || _7891) ? 0.0f : _7903;
            precise float _7907 = _7210 * _7893;
            precise float _7911 = ((_7210 == 0.0f) || (_7893 == 0.0f)) ? 0.0f : _7907;
            precise float _7912 = mad(0.5f, _7898, _5524);
            precise float _7913 = _7417 * _7897;
            precise float _7916 = (_7836 || (_7897 == 0.0f)) ? 0.0f : _7913;
            precise float _7917 = _7219 * _7902;
            precise float _7921 = ((_7219 == 0.0f) || (_7902 == 0.0f)) ? 0.0f : _7917;
            precise float _7922 = _7228 * _7906;
            precise float _7926 = ((_7228 == 0.0f) || (_7906 == 0.0f)) ? 0.0f : _7922;
            precise float _7927 = _7911 * _7912;
            bool _7928 = _7911 == 0.0f;
            bool _7929 = _7912 == 0.0f;
            precise float _7932 = _7916 * _7848;
            precise float _7937 = _7921 * _7912;
            bool _7938 = _7921 == 0.0f;
            precise float _7941 = _7926 * _7912;
            bool _7942 = _7926 == 0.0f;
            uint _9280;
            uint _9281;
            uint _9282;
            if (_7591)
            {
                precise float _7954 = (((_1693 | _1696) & 2147483647u) == 0u) ? asfloat(_1693 & _1696) : max(asfloat(_1693), asfloat(_1696));
                uint _7956 = asuint(_7954);
                precise float _7963 = (-0.0f) - _1739;
                precise float _7964 = 0.00019999999494757503271102905273438f * _7963;
                precise float _7968 = ((_7963 == 0.0f) ? 0.0f : _7964) + 1.0f;
                precise float _7969 = clamp(_7968, 0.0f, 1.0f);
                precise float _7970 = sqrt((((_7956 | _1698) & 2147483647u) == 0u) ? asfloat(_7956 & _1698) : max(_7954, asfloat(_1698)));
                precise float _7971 = 8.0f * _7969;
                precise float _7974 = (_7969 == 0.0f) ? 0.0f : _7971;
                precise float _7975 = _7974 * _7970;
                precise float _7979 = ((_7974 == 0.0f) || (_7970 == 0.0f)) ? 0.0f : _7975;
                uint _7980 = asuint(_7979);
                uint _7989 = uint(int((((1082130432u | _7980) & 2147483647u) == 0u) ? asfloat(1082130432u & _7980) : max(4.0f, _7979)));
                uint _9049;
                uint _9050;
                uint _9051;
                if (int(0u) < int(_7989))
                {
                    uint _7994 = ((_135 + 1184u)) >> 2u;
                    precise float3 _8004 = asfloat(heap_bab(_136).Load<uint3>(_7994 * 4 + 0));
                    precise float _8005 = _8004.x;
                    precise float _8006 = _8004.y;
                    precise float _8007 = _8004.z;
                    precise float _8014 = asfloat(heap_bab(_136).Load<uint>((((_135 + 3072u)) >> 2u) * 4 + 0));
                    precise float _8021 = asfloat(heap_bab(_136).Load<uint>((((_135 + 3184u)) >> 2u) * 4 + 0));
                    precise float _8028 = asfloat(heap_bab(_136).Load<uint>((((_135 + 3296u)) >> 2u) * 4 + 0));
                    precise float _8035 = asfloat(heap_bab(_136).Load<uint>((((_135 + 3408u)) >> 2u) * 4 + 0));
                    uint _8039;
                    uint _8041;
                    uint _8043;
                    uint _8045;
                    bool _11610;
                    bool _11612;
                    uint _8036 = 0u;
                    uint _8038 = 0u;
                    uint _8040 = 1065353216u;
                    uint _8042 = 1065353216u;
                    uint _8044 = 1065353216u;
                    uint _8046 = 0u;
                    uint _8047;
                    precise float _8061;
                    precise float _8062;
                    precise float _8063;
                    precise float _8067;
                    precise float _8078;
                    bool _8082;
                    for (;;)
                    {
                        precise float _8049 = 0.5f + float(int(_8038));
                        precise float _8051 = 1.0f / float(int(_7989));
                        precise float _8052 = _8049 * _8051;
                        precise float _8056 = ((_8049 == 0.0f) || (_8051 == 0.0f)) ? 0.0f : _8052;
                        precise float _8057 = _8056 * _8056;
                        precise float _8058 = 500.0f * _8057;
                        _8061 = (_8057 == 0.0f) ? 0.0f : _8058;
                        _8047 = asuint(_8061);
                        _8062 = mad(_8006, _8061, _1747);
                        _8063 = mad(_8005, _8061, _1748);
                        precise float _8064 = _8062 - _778;
                        precise float _8065 = _8063 - _769;
                        precise float _8066 = _8064 * _8064;
                        _8067 = mad(_8007, _8061, _1749);
                        precise float _8069 = _814 + _8067;
                        precise float _8072 = sqrt(mad(_8069, _8069, mad(_8065, _8065, _8066))) - _814;
                        precise float _8073 = _8072 - _793;
                        precise float _8074 = _8073 * _795;
                        _8078 = clamp(((_8073 == 0.0f) || _1775) ? 0.0f : _8074, 0.0f, 1.0f);
                        _8082 = (1.0f > _8078) ? (!(0.0f < _8078)) : true;
                        uint _8997;
                        uint _8998;
                        uint _8999;
                        if (_8082)
                        {
                            _8997 = 0u;
                            _8998 = 0u;
                            _8999 = 0u;
                        }
                        else
                        {
                            precise float _8088 = asfloat(heap_bab(_136).Load<uint>((((_135 + 1008u)) >> 2u) * 4 + 0));
                            precise float4 _8105 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 832u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp2, float3(mad(_8088, _8063, 0.5f), mad(_8088, _8062, 0.5f), _8078), 0.0f);
                            precise float _8107 = _8105.x;
                            precise float _8108 = _8105.y;
                            precise float _8109 = _8105.z;
                            precise float _8110 = _8105.w;
                            uint _8958;
                            if ((0.0f < _8110) ? false : ((0.0f < _8109) ? false : ((0.0f < _8107) ? false : (!(0.0f < _8108)))))
                            {
                                _8958 = 0u;
                            }
                            else
                            {
                                uint _8121 = ((_135 + 1968u)) >> 2u;
                                precise float3 _8131 = asfloat(heap_bab(_136).Load<uint3>(_8121 * 4 + 0));
                                precise float _8135 = _171.x;
                                precise float _8136 = _171.y;
                                uint _8139 = ((_135 + 1984u)) >> 2u;
                                precise float3 _8149 = asfloat(heap_bab(_136).Load<uint3>(_8139 * 4 + 0));
                                uint _8168 = min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 768u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT);
                                precise float4 _8173 = heap_tex3d(_8168).SampleLevel(samp4, float3(mad(_8135, _8063, _8131.x), mad(_8135, _8062, _8131.y), mad(_8135, _8067, _8131.z)), 2.0f);
                                precise float4 _8177 = heap_tex3d(_8168).SampleLevel(samp4, float3(mad(_8136, _8063, _8149.x), mad(_8136, _8062, _8149.y), mad(_8136, _8067, _8149.z)), 2.0f);
                                precise float _8181 = 32.0f * _8078;
                                precise float _8184 = clamp((_8078 == 0.0f) ? 0.0f : _8181, 0.0f, 1.0f);
                                precise float _8185 = _8184 * _8107;
                                bool _8186 = _8184 == 0.0f;
                                precise float _8189 = (_8186 || (_8107 == 0.0f)) ? 0.0f : _8185;
                                precise float _8190 = _8184 * _8108;
                                precise float _8193 = (_8186 || (_8108 == 0.0f)) ? 0.0f : _8190;
                                precise float _8194 = _8184 * _8109;
                                precise float _8197 = (_8186 || (_8109 == 0.0f)) ? 0.0f : _8194;
                                precise float _8198 = _8184 * _8110;
                                precise float _8201 = (_8186 || (_8110 == 0.0f)) ? 0.0f : _8198;
                                precise float _8202 = mad(_8173.x, 2.0f, -1.0f);
                                precise float _8203 = mad(_8173.y, 2.0f, -1.0f);
                                precise float _8204 = mad(_8177.y, 2.0f, -1.0f);
                                precise float _8205 = mad(_8177.x, 2.0f, -1.0f);
                                uint _8391;
                                if ((0.0f < _8189) ? false : true)
                                {
                                    _8391 = 0u;
                                }
                                else
                                {
                                    uint _8210 = ((_135 + 2384u)) >> 2u;
                                    precise float4 _8223 = asfloat(heap_bab(_136).Load<uint4>(_8210 * 4 + 0));
                                    precise float _8226 = _8223.z;
                                    uint _8230 = ((_135 + 2976u)) >> 2u;
                                    uint4 _row14 = heap_bab(_136).Load<uint4>((_8230 + 0u) * 4 + 0);
                                    precise float4 _8240 = asfloat(uint4(_row14.x, _row14.y, _800, _row14.w));
                                    precise float _8241 = _8240.x;
                                    precise float _8242 = _8240.y;
                                    precise float _8243 = _8240.w;
                                    uint _8246 = ((_135 + 2992u)) >> 2u;
                                    uint4 _row15 = heap_bab(_136).Load<uint4>((_8246 + 0u) * 4 + 0);
                                    precise float4 _8256 = asfloat(uint4(_row15.x, _row15.y, _800, _row15.w));
                                    uint _8262 = ((_135 + 3008u)) >> 2u;
                                    uint4 _row16 = heap_bab(_136).Load<uint4>((_8262 + 0u) * 4 + 0);
                                    precise float4 _8272 = asfloat(uint4(_row16.x, _800, _row16.z, _row16.w));
                                    precise float _8273 = _8272.x;
                                    uint _8278 = ((_135 + 3024u)) >> 2u;
                                    uint4 _row17 = heap_bab(_136).Load<uint4>((_8278 + 0u) * 4 + 0);
                                    precise float4 _8288 = asfloat(uint4(_row17.x, _row17.y, _800, _row17.w));
                                    precise float _8289 = _8288.x;
                                    precise float _8290 = _8288.y;
                                    precise float _8291 = _8288.w;
                                    uint _8294 = ((_135 + 3040u)) >> 2u;
                                    uint4 _row18 = heap_bab(_136).Load<uint4>((_8294 + 0u) * 4 + 0);
                                    precise float4 _8304 = asfloat(uint4(_row18.x, _row18.y, _800, _row18.w));
                                    precise float _8308 = _8256.y - _8242;
                                    precise float _8310 = _8304.w - _8291;
                                    precise float _8312 = _8256.x - _8241;
                                    precise float _8314 = _8256.w - _8243;
                                    precise float _8316 = _8290 * _8205;
                                    precise float _8322 = clamp(mad(_8078, _8272.w, _8272.z), 0.0f, 1.0f);
                                    uint _8323 = WaveReadLaneFirst(asuint(_8310));
                                    uint _8324 = WaveReadLaneFirst(asuint(_8308));
                                    uint _8325 = WaveReadLaneFirst(asuint(_8314));
                                    uint _8326 = WaveReadLaneFirst(asuint(_8312));
                                    precise float _8327 = _8289 * _8202;
                                    precise float _8338 = mad(asfloat(_8325), _8322, _8243);
                                    precise float _8339 = _8273 * _8189;
                                    precise float _8344 = clamp(((_8273 == 0.0f) || (_8189 == 0.0f)) ? 0.0f : _8339, 0.0f, 1.0f);
                                    precise float _8349 = _8338 * _8344;
                                    precise float _8353 = ((_8338 == 0.0f) || (_8344 == 0.0f)) ? 0.0f : _8349;
                                    precise float _8354 = mad(mad(_8304.x, _8203, ((_8289 == 0.0f) || (_8202 == 0.0f)) ? 0.0f : _8327), mad(asfloat(_8326), _8322, _8241), mad(mad(_8304.y, _8204, ((_8290 == 0.0f) || (_8205 == 0.0f)) ? 0.0f : _8316), mad(asfloat(_8324), _8322, _8242), mad(asfloat(_8323), _8189, _8291)));
                                    precise float _8355 = _8223.w - _8226;
                                    precise float _8357 = _8353 * _8354;
                                    precise float _8361 = ((_8353 == 0.0f) || (_8354 == 0.0f)) ? 0.0f : _8357;
                                    uint _8363 = WaveReadLaneFirst(asuint(_8355));
                                    precise float _8367 = ((asuint(_8361) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _8361);
                                    precise float _8368 = (-0.0f) - _8367;
                                    precise float _8370 = _8014 * _8367;
                                    precise float _8374 = ((_8014 == 0.0f) || (_8367 == 0.0f)) ? 0.0f : _8370;
                                    precise float _8379 = mad(asfloat(_8363), clamp(mad(abs(mad(_8368, _8014, _8189)), _8223.y, _8223.x), 0.0f, 1.0f), _8226);
                                    precise float _8380 = _8379 * _8374;
                                    precise float _8384 = ((_8379 == 0.0f) || (_8374 == 0.0f)) ? 0.0f : _8380;
                                    _8391 = asuint(((asuint(_8384) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _8384));
                                }
                                uint _8581;
                                if ((0.0f < _8193) ? false : true)
                                {
                                    _8581 = _8391;
                                }
                                else
                                {
                                    uint _8396 = ((_135 + 2384u)) >> 2u;
                                    precise float4 _8409 = asfloat(heap_bab(_136).Load<uint4>(_8396 * 4 + 0));
                                    precise float _8412 = _8409.z;
                                    uint _8416 = ((_135 + 3088u)) >> 2u;
                                    uint4 _row19 = heap_bab(_136).Load<uint4>((_8416 + 0u) * 4 + 0);
                                    precise float4 _8426 = asfloat(uint4(_row19.x, _row19.y, _800, _row19.w));
                                    precise float _8427 = _8426.x;
                                    precise float _8428 = _8426.y;
                                    precise float _8429 = _8426.w;
                                    uint _8432 = ((_135 + 3104u)) >> 2u;
                                    uint4 _row20 = heap_bab(_136).Load<uint4>((_8432 + 0u) * 4 + 0);
                                    precise float4 _8442 = asfloat(uint4(_row20.x, _row20.y, _800, _row20.w));
                                    uint _8448 = ((_135 + 3120u)) >> 2u;
                                    uint4 _row21 = heap_bab(_136).Load<uint4>((_8448 + 0u) * 4 + 0);
                                    precise float4 _8458 = asfloat(uint4(_row21.x, _800, _row21.z, _row21.w));
                                    precise float _8459 = _8458.x;
                                    uint _8464 = ((_135 + 3136u)) >> 2u;
                                    uint4 _row22 = heap_bab(_136).Load<uint4>((_8464 + 0u) * 4 + 0);
                                    precise float4 _8474 = asfloat(uint4(_row22.x, _row22.y, _800, _row22.w));
                                    precise float _8475 = _8474.x;
                                    precise float _8476 = _8474.y;
                                    precise float _8477 = _8474.w;
                                    uint _8480 = ((_135 + 3152u)) >> 2u;
                                    uint4 _row23 = heap_bab(_136).Load<uint4>((_8480 + 0u) * 4 + 0);
                                    precise float4 _8490 = asfloat(uint4(_row23.x, _row23.y, _800, _row23.w));
                                    precise float _8494 = _8442.y - _8428;
                                    precise float _8496 = _8490.w - _8477;
                                    precise float _8498 = _8442.x - _8427;
                                    precise float _8500 = _8442.w - _8429;
                                    precise float _8502 = _8476 * _8205;
                                    precise float _8508 = clamp(mad(_8078, _8458.w, _8458.z), 0.0f, 1.0f);
                                    uint _8509 = WaveReadLaneFirst(asuint(_8496));
                                    uint _8510 = WaveReadLaneFirst(asuint(_8494));
                                    uint _8511 = WaveReadLaneFirst(asuint(_8500));
                                    uint _8512 = WaveReadLaneFirst(asuint(_8498));
                                    precise float _8513 = _8475 * _8202;
                                    precise float _8524 = mad(asfloat(_8511), _8508, _8429);
                                    precise float _8525 = _8459 * _8193;
                                    precise float _8530 = clamp(((_8459 == 0.0f) || (_8193 == 0.0f)) ? 0.0f : _8525, 0.0f, 1.0f);
                                    precise float _8535 = _8524 * _8530;
                                    precise float _8539 = ((_8524 == 0.0f) || (_8530 == 0.0f)) ? 0.0f : _8535;
                                    precise float _8540 = mad(mad(_8490.x, _8203, ((_8475 == 0.0f) || (_8202 == 0.0f)) ? 0.0f : _8513), mad(asfloat(_8512), _8508, _8427), mad(mad(_8490.y, _8204, ((_8476 == 0.0f) || (_8205 == 0.0f)) ? 0.0f : _8502), mad(asfloat(_8510), _8508, _8428), mad(asfloat(_8509), _8193, _8477)));
                                    precise float _8541 = _8409.w - _8412;
                                    precise float _8543 = _8539 * _8540;
                                    precise float _8547 = ((_8539 == 0.0f) || (_8540 == 0.0f)) ? 0.0f : _8543;
                                    uint _8549 = WaveReadLaneFirst(asuint(_8541));
                                    precise float _8553 = ((asuint(_8547) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _8547);
                                    precise float _8554 = (-0.0f) - _8553;
                                    precise float _8556 = _8021 * _8553;
                                    precise float _8560 = ((_8021 == 0.0f) || (_8553 == 0.0f)) ? 0.0f : _8556;
                                    precise float _8565 = mad(asfloat(_8549), clamp(mad(abs(mad(_8554, _8021, _8193)), _8409.y, _8409.x), 0.0f, 1.0f), _8412);
                                    precise float _8566 = _8565 * _8560;
                                    precise float _8570 = ((_8565 == 0.0f) || (_8560 == 0.0f)) ? 0.0f : _8566;
                                    uint _8571 = asuint(_8570);
                                    _8581 = asuint((((_8391 | _8571) & 2147483647u) == 0u) ? asfloat(_8391 & _8571) : max(asfloat(_8391), _8570));
                                }
                                uint _8771;
                                if ((0.0f < _8197) ? false : true)
                                {
                                    _8771 = _8581;
                                }
                                else
                                {
                                    uint _8586 = ((_135 + 2384u)) >> 2u;
                                    precise float4 _8599 = asfloat(heap_bab(_136).Load<uint4>(_8586 * 4 + 0));
                                    precise float _8602 = _8599.z;
                                    uint _8606 = ((_135 + 3200u)) >> 2u;
                                    uint4 _row24 = heap_bab(_136).Load<uint4>((_8606 + 0u) * 4 + 0);
                                    precise float4 _8616 = asfloat(uint4(_row24.x, _row24.y, _800, _row24.w));
                                    precise float _8617 = _8616.x;
                                    precise float _8618 = _8616.y;
                                    precise float _8619 = _8616.w;
                                    uint _8622 = ((_135 + 3216u)) >> 2u;
                                    uint4 _row25 = heap_bab(_136).Load<uint4>((_8622 + 0u) * 4 + 0);
                                    precise float4 _8632 = asfloat(uint4(_row25.x, _row25.y, _800, _row25.w));
                                    uint _8638 = ((_135 + 3232u)) >> 2u;
                                    uint4 _row26 = heap_bab(_136).Load<uint4>((_8638 + 0u) * 4 + 0);
                                    precise float4 _8648 = asfloat(uint4(_row26.x, _800, _row26.z, _row26.w));
                                    precise float _8649 = _8648.x;
                                    uint _8654 = ((_135 + 3248u)) >> 2u;
                                    uint4 _row27 = heap_bab(_136).Load<uint4>((_8654 + 0u) * 4 + 0);
                                    precise float4 _8664 = asfloat(uint4(_row27.x, _row27.y, _800, _row27.w));
                                    precise float _8665 = _8664.x;
                                    precise float _8666 = _8664.y;
                                    precise float _8667 = _8664.w;
                                    uint _8670 = ((_135 + 3264u)) >> 2u;
                                    uint4 _row28 = heap_bab(_136).Load<uint4>((_8670 + 0u) * 4 + 0);
                                    precise float4 _8680 = asfloat(uint4(_row28.x, _row28.y, _800, _row28.w));
                                    precise float _8684 = _8632.y - _8618;
                                    precise float _8686 = _8680.w - _8667;
                                    precise float _8688 = _8632.x - _8617;
                                    precise float _8690 = _8632.w - _8619;
                                    precise float _8692 = _8666 * _8205;
                                    precise float _8698 = clamp(mad(_8078, _8648.w, _8648.z), 0.0f, 1.0f);
                                    uint _8699 = WaveReadLaneFirst(asuint(_8686));
                                    uint _8700 = WaveReadLaneFirst(asuint(_8684));
                                    uint _8701 = WaveReadLaneFirst(asuint(_8690));
                                    uint _8702 = WaveReadLaneFirst(asuint(_8688));
                                    precise float _8703 = _8665 * _8202;
                                    precise float _8714 = mad(asfloat(_8701), _8698, _8619);
                                    precise float _8715 = _8649 * _8197;
                                    precise float _8720 = clamp(((_8649 == 0.0f) || (_8197 == 0.0f)) ? 0.0f : _8715, 0.0f, 1.0f);
                                    precise float _8725 = _8714 * _8720;
                                    precise float _8729 = ((_8714 == 0.0f) || (_8720 == 0.0f)) ? 0.0f : _8725;
                                    precise float _8730 = mad(mad(_8680.x, _8203, ((_8665 == 0.0f) || (_8202 == 0.0f)) ? 0.0f : _8703), mad(asfloat(_8702), _8698, _8617), mad(mad(_8680.y, _8204, ((_8666 == 0.0f) || (_8205 == 0.0f)) ? 0.0f : _8692), mad(asfloat(_8700), _8698, _8618), mad(asfloat(_8699), _8197, _8667)));
                                    precise float _8731 = _8599.w - _8602;
                                    precise float _8733 = _8729 * _8730;
                                    precise float _8737 = ((_8729 == 0.0f) || (_8730 == 0.0f)) ? 0.0f : _8733;
                                    uint _8739 = WaveReadLaneFirst(asuint(_8731));
                                    precise float _8743 = ((asuint(_8737) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _8737);
                                    precise float _8744 = (-0.0f) - _8743;
                                    precise float _8746 = _8028 * _8743;
                                    precise float _8750 = ((_8028 == 0.0f) || (_8743 == 0.0f)) ? 0.0f : _8746;
                                    precise float _8755 = mad(asfloat(_8739), clamp(mad(abs(mad(_8744, _8028, _8197)), _8599.y, _8599.x), 0.0f, 1.0f), _8602);
                                    precise float _8756 = _8755 * _8750;
                                    precise float _8760 = ((_8755 == 0.0f) || (_8750 == 0.0f)) ? 0.0f : _8756;
                                    uint _8761 = asuint(_8760);
                                    _8771 = asuint((((_8581 | _8761) & 2147483647u) == 0u) ? asfloat(_8581 & _8761) : max(asfloat(_8581), _8760));
                                }
                                uint _11737;
                                if ((0.0f < _8201) ? false : true)
                                {
                                    _11737 = _8771;
                                }
                                else
                                {
                                    uint _8776 = ((_135 + 2384u)) >> 2u;
                                    precise float4 _8789 = asfloat(heap_bab(_136).Load<uint4>(_8776 * 4 + 0));
                                    precise float _8792 = _8789.z;
                                    uint _8796 = ((_135 + 3312u)) >> 2u;
                                    uint4 _row29 = heap_bab(_136).Load<uint4>((_8796 + 0u) * 4 + 0);
                                    precise float4 _8806 = asfloat(uint4(_row29.x, _row29.y, _800, _row29.w));
                                    precise float _8807 = _8806.x;
                                    precise float _8808 = _8806.y;
                                    precise float _8809 = _8806.w;
                                    uint _8812 = ((_135 + 3328u)) >> 2u;
                                    uint4 _row30 = heap_bab(_136).Load<uint4>((_8812 + 0u) * 4 + 0);
                                    precise float4 _8822 = asfloat(uint4(_row30.x, _row30.y, _800, _row30.w));
                                    uint _8828 = ((_135 + 3344u)) >> 2u;
                                    uint4 _row31 = heap_bab(_136).Load<uint4>((_8828 + 0u) * 4 + 0);
                                    precise float4 _8838 = asfloat(uint4(_row31.x, _800, _row31.z, _row31.w));
                                    precise float _8839 = _8838.x;
                                    uint _8844 = ((_135 + 3360u)) >> 2u;
                                    uint4 _row32 = heap_bab(_136).Load<uint4>((_8844 + 0u) * 4 + 0);
                                    precise float4 _8854 = asfloat(uint4(_row32.x, _row32.y, _800, _row32.w));
                                    precise float _8855 = _8854.x;
                                    precise float _8856 = _8854.y;
                                    precise float _8857 = _8854.w;
                                    uint _8860 = ((_135 + 3376u)) >> 2u;
                                    uint4 _row33 = heap_bab(_136).Load<uint4>((_8860 + 0u) * 4 + 0);
                                    precise float4 _8870 = asfloat(uint4(_row33.x, _row33.y, _800, _row33.w));
                                    precise float _8874 = _8789.w - _8792;
                                    precise float _8875 = _8822.y - _8808;
                                    precise float _8877 = _8870.w - _8857;
                                    precise float _8879 = _8822.x - _8807;
                                    precise float _8881 = _8822.w - _8809;
                                    precise float _8883 = _8856 * _8205;
                                    precise float _8889 = clamp(mad(_8078, _8838.w, _8838.z), 0.0f, 1.0f);
                                    uint _8890 = WaveReadLaneFirst(asuint(_8875));
                                    uint _8891 = WaveReadLaneFirst(asuint(_8877));
                                    uint _8892 = WaveReadLaneFirst(asuint(_8881));
                                    uint _8893 = WaveReadLaneFirst(asuint(_8879));
                                    precise float _8894 = _8855 * _8202;
                                    precise float _8906 = mad(asfloat(_8892), _8889, _8809);
                                    precise float _8907 = _8839 * _8201;
                                    precise float _8912 = clamp(((_8839 == 0.0f) || (_8201 == 0.0f)) ? 0.0f : _8907, 0.0f, 1.0f);
                                    precise float _8916 = _8906 * _8912;
                                    precise float _8920 = ((_8906 == 0.0f) || (_8912 == 0.0f)) ? 0.0f : _8916;
                                    precise float _8921 = mad(mad(_8870.x, _8203, ((_8855 == 0.0f) || (_8202 == 0.0f)) ? 0.0f : _8894), mad(asfloat(_8893), _8889, _8807), mad(mad(_8870.y, _8204, ((_8856 == 0.0f) || (_8205 == 0.0f)) ? 0.0f : _8883), mad(asfloat(_8890), _8889, _8808), mad(asfloat(_8891), _8201, _8857)));
                                    precise float _8922 = _8920 * _8921;
                                    precise float _8926 = ((_8920 == 0.0f) || (_8921 == 0.0f)) ? 0.0f : _8922;
                                    precise float _8931 = ((asuint(_8926) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _8926);
                                    precise float _8932 = (-0.0f) - _8931;
                                    precise float _8934 = _8035 * _8931;
                                    precise float _8938 = ((_8035 == 0.0f) || (_8931 == 0.0f)) ? 0.0f : _8934;
                                    precise float _8942 = mad(_8874, clamp(mad(abs(mad(_8932, _8035, _8201)), _8789.y, _8789.x), 0.0f, 1.0f), _8792);
                                    precise float _8943 = _8942 * _8938;
                                    precise float _8947 = ((_8942 == 0.0f) || (_8938 == 0.0f)) ? 0.0f : _8943;
                                    uint _8948 = asuint(_8947);
                                    _11737 = asuint((((_8771 | _8948) & 2147483647u) == 0u) ? asfloat(_8771 & _8948) : max(asfloat(_8771), _8947));
                                }
                                _8958 = _11737;
                            }
                            precise float _8959 = asfloat(_8958);
                            precise float _8964 = clamp(((_8958 & 2147483647u) == 0u) ? _8959 : max(_8959, _8959), 0.0f, 1.0f);
                            uint _8967 = ((_135 + 944u)) >> 2u;
                            precise float3 _8977 = asfloat(heap_bab(_136).Load<uint3>(_8967 * 4 + 0));
                            precise float _8978 = _8977.x;
                            precise float _8979 = _8977.y;
                            precise float _8980 = _8977.z;
                            precise float _8981 = _8978 * _8964;
                            bool _8983 = _8964 == 0.0f;
                            precise float _8987 = _8979 * _8964;
                            precise float _8992 = _8980 * _8964;
                            _8997 = asuint(((_8980 == 0.0f) || _8983) ? 0.0f : _8992);
                            _8998 = asuint(((_8979 == 0.0f) || _8983) ? 0.0f : _8987);
                            _8999 = asuint(((_8978 == 0.0f) || _8983) ? 0.0f : _8981);
                        }
                        precise float _9001 = _8061 - asfloat(_8046);
                        precise float _9002 = (-1.44269502162933349609375f) * _9001;
                        precise float _9004 = (_9001 == 0.0f) ? 0.0f : _9002;
                        precise float _9005 = asfloat(_8999);
                        precise float _9006 = _9004 * _9005;
                        bool _9007 = _9004 == 0.0f;
                        precise float _9011 = asfloat(_8998);
                        precise float _9012 = _9004 * _9011;
                        precise float _9016 = asfloat(_8997);
                        precise float _9017 = _9004 * _9016;
                        precise float _9021 = exp2((_9007 || (_9005 == 0.0f)) ? 0.0f : _9006);
                        precise float _9022 = exp2((_9007 || (_9011 == 0.0f)) ? 0.0f : _9012);
                        precise float _9023 = exp2((_9007 || (_9016 == 0.0f)) ? 0.0f : _9017);
                        precise float _9024 = asfloat(_8044);
                        precise float _9025 = _9021 * _9024;
                        precise float _9029 = ((_9021 == 0.0f) || (_9024 == 0.0f)) ? 0.0f : _9025;
                        _8045 = asuint(_9029);
                        precise float _9030 = asfloat(_8042);
                        precise float _9031 = _9022 * _9030;
                        precise float _9035 = ((_9022 == 0.0f) || (_9030 == 0.0f)) ? 0.0f : _9031;
                        _8043 = asuint(_9035);
                        precise float _9037 = asfloat(_8040);
                        precise float _9038 = _9023 * _9037;
                        precise float _9042 = ((_9023 == 0.0f) || (_9037 == 0.0f)) ? 0.0f : _9038;
                        _8041 = asuint(_9042);
                        if ((0.0f == _9042) || ((0.0f == _9035) || (0.0f == _9029)))
                        {
                            _11610 = false;
                            _11612 = false;
                            break;
                        }
                        _8039 = _8038 + 1u;
                        if (int(_8039) >= int(_7989))
                        {
                            _11610 = true;
                            _11612 = false;
                            break;
                        }
                        else
                        {
                            uint _8037 = _8036 + 1u;
                            if (_8037 < 4096u)
                            {
                                _8036 = _8037;
                                _8038 = _8039;
                                _8040 = _8041;
                                _8042 = _8043;
                                _8044 = _8045;
                                _8046 = _8047;
                                continue;
                            }
                            else
                            {
                                _11610 = _11839;
                                _11612 = true;
                                break;
                            }
                        }
                    }
                    if (_11612)
                    {
                        _11600 = false;
                        _11620 = _800;
                        _11622 = _800;
                        _11624 = _800;
                        _11626 = _800;
                        _11628 = _800;
                        _11630 = _800;
                        _11632 = _800;
                        _11634 = _800;
                        _11636 = _800;
                        _11638 = _800;
                        _11640 = _800;
                        _11642 = _800;
                        _11644 = _800;
                        _11646 = _800;
                        _11648 = _800;
                        _11650 = _800;
                        _11652 = _800;
                        _11654 = _800;
                        _11656 = _800;
                        _11658 = _800;
                        _11660 = _800;
                        _11662 = _800;
                        _11664 = _800;
                        break;
                    }
                    uint _11734;
                    uint _11735;
                    uint _11736;
                    if (_11610)
                    {
                        _11734 = _8041;
                        _11735 = _8043;
                        _11736 = _8045;
                    }
                    else
                    {
                        _11734 = _8041;
                        _11735 = _8043;
                        _11736 = _8045;
                    }
                    _9049 = _11734;
                    _9050 = _11735;
                    _9051 = _11736;
                }
                else
                {
                    _9049 = 1065353216u;
                    _9050 = 1065353216u;
                    _9051 = 1065353216u;
                }
                precise float _9052 = (-0.100000001490116119384765625f) + _5508;
                precise float _9055 = (-0.00999999977648258209228515625f) + asfloat(_9051);
                precise float _9058 = (-0.00999999977648258209228515625f) + asfloat(_9050);
                precise float _9060 = (-0.00999999977648258209228515625f) + asfloat(_9049);
                precise float _9061 = _9052 + (((_5510 == 0.0f) || (_5518 == 0.0f)) ? 0.0f : _5519);
                precise float _9062 = 1.01010096073150634765625f * _9055;
                precise float _9066 = clamp((_9055 == 0.0f) ? 0.0f : _9062, 0.0f, 1.0f);
                precise float _9067 = (-0.0f) - _9055;
                precise float _9068 = _9067 * 1.01010096073150634765625f;
                precise float _9071 = ((_9067 == 0.0f) ? 0.0f : _9068) + 1.0f;
                precise float _9073 = 1.01010096073150634765625f * _9060;
                precise float _9076 = clamp((_9060 == 0.0f) ? 0.0f : _9073, 0.0f, 1.0f);
                precise float _9077 = (-0.0f) - _9060;
                precise float _9078 = _9077 * 1.01010096073150634765625f;
                precise float _9081 = ((_9077 == 0.0f) ? 0.0f : _9078) + 1.0f;
                precise float _9083 = 1.01010096073150634765625f * _9058;
                precise float _9086 = clamp((_9058 == 0.0f) ? 0.0f : _9083, 0.0f, 1.0f);
                precise float _9087 = (-0.0f) - _9058;
                precise float _9088 = _9087 * 1.01010096073150634765625f;
                precise float _9091 = ((_9087 == 0.0f) ? 0.0f : _9088) + 1.0f;
                precise float _9093 = 1.111111164093017578125f * _9061;
                precise float _9097 = clamp((_9061 == 0.0f) ? 0.0f : _9093, 0.0f, 1.0f);
                precise float _9107 = (((_4946 | _4945) & 2147483647u) == 0u) ? asfloat(_4946 & _4945) : max(asfloat(_4946), asfloat(_4945));
                uint _9109 = asuint(_9107);
                precise float _9115 = (((_9109 | _4944) & 2147483647u) == 0u) ? asfloat(_9109 & _4944) : max(_9107, asfloat(_4944));
                precise float _9116 = mad(0.5f, clamp(_9081, 0.0f, 1.0f), _9076);
                precise float _9117 = mad(0.5f, clamp(_9071, 0.0f, 1.0f), _9066);
                precise float _9118 = mad(0.5f, clamp(_9091, 0.0f, 1.0f), _9086);
                precise float _9119 = asfloat(_7041);
                precise float _9120 = _9097 * _9119;
                bool _9121 = _9097 == 0.0f;
                uint _9129 = ((_135 + 2080u)) >> 2u;
                precise float3 _9139 = asfloat(heap_bab(_136).Load<uint3>(_9129 * 4 + 0));
                uint _9146 = ((_135 + 2096u)) >> 2u;
                precise float3 _9156 = asfloat(heap_bab(_136).Load<uint3>(_9146 * 4 + 0));
                precise float _9160 = _9117 * _7911;
                precise float _9164 = _9118 * _7921;
                precise float _9168 = _9116 * _7926;
                precise float _9172 = asfloat(_7042);
                precise float _9174 = _9097 * _9172;
                precise float _9178 = asfloat(_7043);
                precise float _9179 = _9097 * _9178;
                precise float _9184 = abs(_7273.w);
                precise float _9185 = mad(_9184, mad(_9097, _9119, -1.0f), 1.0f);
                precise float _9186 = mad(_9184, mad(_9097, _9172, -1.0f), 1.0f);
                precise float _9187 = _7477 * _9066;
                bool _9189 = _9066 == 0.0f;
                precise float _9191 = ((_7477 == 0.0f) || _9189) ? 0.0f : _9187;
                precise float _9192 = _7473 * _9086;
                bool _9194 = _9086 == 0.0f;
                precise float _9196 = ((_7473 == 0.0f) || _9194) ? 0.0f : _9192;
                precise float _9197 = mad(_9184, mad(_9097, _9178, -1.0f), 1.0f);
                precise float _9198 = _9185 * _9066;
                precise float _9202 = (-0.0f) - _9185;
                precise float _9204 = _9186 * _9086;
                precise float _9208 = (-0.0f) - _9186;
                precise float _9210 = _7469 * _9076;
                bool _9212 = _9076 == 0.0f;
                precise float _9214 = ((_7469 == 0.0f) || _9212) ? 0.0f : _9210;
                precise float _9215 = _9197 * _9076;
                precise float _9222 = clamp(mad(_9115, _9139.x, _9156.x), 0.0f, 1.0f);
                precise float _9225 = (-0.0f) - _9197;
                precise float _9229 = clamp(mad(_9115, _9139.z, _9156.z), 0.0f, 1.0f);
                precise float _9230 = _9222 * _1619;
                precise float _9236 = asfloat(_7681);
                precise float _9237 = _9229 * _9236;
                bool _9238 = _9229 == 0.0f;
                precise float _9242 = mad(0.3183098733425140380859375f, clamp(mad(_9115, _9139.y, _9156.y), 0.0f, 1.0f), ((_9222 == 0.0f) || (_1619 == 0.0f)) ? 0.0f : _9230);
                precise float _9243 = _9242 + ((_7825 || (_7797 == 0.0f)) ? 0.0f : _7824);
                precise float _9244 = _9242 + ((_7825 || (_7800 == 0.0f)) ? 0.0f : _7840);
                precise float _9245 = _9242 + ((_7825 || (_7803 == 0.0f)) ? 0.0f : _7844);
                precise float _9246 = _9191 * _9243;
                precise float _9251 = _9196 * _9244;
                precise float _9256 = _9214 * _9245;
                precise float _9261 = asfloat(_7680);
                precise float _9262 = _9229 * _9261;
                precise float _9266 = asfloat(_7679);
                precise float _9267 = _9229 * _9266;
                _9280 = asuint(mad((_9238 || (_9266 == 0.0f)) ? 0.0f : _9267, mad(0.75f, mad(_9225, _9076, 1.0f), ((_9197 == 0.0f) || _9212) ? 0.0f : _9215), mad(((_9214 == 0.0f) || (_9245 == 0.0f)) ? 0.0f : _9256, (_9121 || (_9178 == 0.0f)) ? 0.0f : _9179, ((_9116 == 0.0f) || _7942) ? 0.0f : _9168)));
                _9281 = asuint(mad((_9238 || (_9261 == 0.0f)) ? 0.0f : _9262, mad(0.75f, mad(_9208, _9086, 1.0f), ((_9186 == 0.0f) || _9194) ? 0.0f : _9204), mad(((_9196 == 0.0f) || (_9244 == 0.0f)) ? 0.0f : _9251, (_9121 || (_9172 == 0.0f)) ? 0.0f : _9174, ((_9118 == 0.0f) || _7938) ? 0.0f : _9164)));
                _9282 = asuint(mad((_9238 || (_9236 == 0.0f)) ? 0.0f : _9237, mad(0.75f, mad(_9202, _9066, 1.0f), ((_9185 == 0.0f) || _9189) ? 0.0f : _9198), mad(((_9191 == 0.0f) || (_9243 == 0.0f)) ? 0.0f : _9246, (_9121 || (_9119 == 0.0f)) ? 0.0f : _9120, ((_9117 == 0.0f) || _7928) ? 0.0f : _9160)));
            }
            else
            {
                _9280 = 0u;
                _9281 = 0u;
                _9282 = 0u;
            }
            uint _9286 = ((_135 + 2176u)) >> 2u;
            precise float3 _9296 = asfloat(heap_bab(_136).Load<uint3>(_9286 * 4 + 0));
            uint _9313 = ((_135 + 2224u)) >> 2u;
            precise float4 _9326 = asfloat(heap_bab(_136).Load<uint4>(_9313 * 4 + 0));
            uint _9334 = ((_135 + 2240u)) >> 2u;
            precise float4 _9347 = asfloat(heap_bab(_136).Load<uint4>(_9334 * 4 + 0));
            precise float _9350 = _9347.z;
            precise float _9352 = 1.0f / asfloat(uint3(_800, _800, heap_bab(_136).Load<uint>(((((_135 + 2208u)) >> 2u) + 2u) * 4 + 0))).z;
            uint _9358 = ((_135 + 2256u)) >> 2u;
            precise float4 _9371 = asfloat(heap_bab(_136).Load<uint4>(_9358 * 4 + 0));
            precise float _9374 = _9371.z;
            precise float _9375 = _9371.w;
            precise float _9376 = _1749 * _9352;
            precise float _9382 = 1.0f + log2((_7049 || (_9352 == 0.0f)) ? 0.0f : _9376);
            precise float _9383 = _7711.w + _9382;
            precise float4 _9404 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 2112u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp5, float2(mad(_9326.z, _1748, _9326.x), mad(_9326.w, _1747, _9326.y)), ((asuint(_9383) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _9383));
            uint _9412 = ((_135 + 2192u)) >> 2u;
            uint3 _row34 = heap_bab(_136).Load<uint3>((_9412 + 1u) * 4 + 0);
            precise float4 _9423 = asfloat(uint4(_800, _row34.x, _row34.y, _row34.z));
            precise float _9426 = _9423.w;
            precise float _9427 = _3863 * _3863;
            uint _9431 = ((_135 + 2880u)) >> 2u;
            uint3 _row35 = heap_bab(_136).Load<uint3>((_9431 + 1u) * 4 + 0);
            precise float4 _9442 = asfloat(uint4(_800, _row35.x, _row35.y, _row35.z));
            precise float _9448 = _9347.w - _9350;
            precise float _9451 = 1.0f - mad(_9423.z, _1749, _9423.y);
            precise float _9455 = log2(clamp(_9451, 0.0f, 1.0f));
            precise float _9456 = mad(_9448, clamp(mad(sqrt(mad(_3871, _3871, mad(_3864, _3864, _9427))), _9347.x, _9347.y), 0.0f, 1.0f), _9350);
            precise float _9457 = _9426 * _9455;
            precise float _9462 = exp2(((_9426 == 0.0f) || (_9455 == 0.0f)) ? 0.0f : _9457);
            precise float _9463 = mad(_9296.x, _9404.x, _9442.y);
            precise float _9464 = mad(_9296.y, _9404.y, _9442.z);
            precise float _9465 = mad(_9296.z, _9404.z, _9442.w);
            precise float _9466 = _9462 * _9463;
            bool _9467 = _9462 == 0.0f;
            precise float _9470 = (_9467 || (_9463 == 0.0f)) ? 0.0f : _9466;
            precise float _9471 = _9462 * _9464;
            precise float _9474 = (_9467 || (_9464 == 0.0f)) ? 0.0f : _9471;
            precise float _9475 = _9462 * _9465;
            precise float _9478 = (_9467 || (_9465 == 0.0f)) ? 0.0f : _9475;
            precise float _9479 = _9470 * _9456;
            bool _9481 = _9456 == 0.0f;
            precise float _9483 = ((_9470 == 0.0f) || _9481) ? 0.0f : _9479;
            precise float _9484 = _9474 * _9456;
            precise float _9487 = ((_9474 == 0.0f) || _9481) ? 0.0f : _9484;
            precise float _9488 = _9478 * _9456;
            precise float _9491 = ((_9478 == 0.0f) || _9481) ? 0.0f : _9488;
            uint _9512;
            if (_9374 == (-1.0f))
            {
                _9512 = 1065353216u;
            }
            else
            {
                precise float _9492 = _1747 - _9371.y;
                precise float _9493 = _1748 - _9371.x;
                precise float _9494 = 1.0f - _9375;
                precise float _9495 = _9492 * _9492;
                precise float _9498 = 1.0f / _9494;
                precise float _9499 = (-0.0f) - _9375;
                precise float _9500 = mad(_9374, sqrt(mad(_9493, _9493, _9495)), _9499);
                precise float _9501 = _9500 * _9498;
                precise float _9506 = clamp(((_9500 == 0.0f) || (_9498 == 0.0f)) ? 0.0f : _9501, 0.0f, 1.0f);
                precise float _9507 = (-2.0f) * _9506;
                precise float _9508 = _9507 + 3.0f;
                precise float _9509 = _9506 * _9506;
                _9512 = asuint(mad(_9509, _9508, 9.9999997473787516355514526367188e-05f));
            }
            precise float _9513 = asfloat(_9512);
            precise float _9514 = _9487 * _9513;
            bool _9516 = _9513 == 0.0f;
            precise float _9518 = ((_9487 == 0.0f) || _9516) ? 0.0f : _9514;
            precise float _9520 = _7623 + ((_7942 || _7929) ? 0.0f : _7941);
            precise float _9521 = (-0.25f) + _5524;
            precise float _9523 = _9483 * _9513;
            precise float _9526 = ((_9483 == 0.0f) || _9516) ? 0.0f : _9523;
            precise float _9527 = _9491 * _9513;
            precise float _9530 = ((_9491 == 0.0f) || _9516) ? 0.0f : _9527;
            precise float _9531 = _7618 + ((_7928 || _7929) ? 0.0f : _7927);
            precise float _9532 = _2228 * _7058;
            precise float _9535 = ((_2228 == 0.0f) || _7813) ? 0.0f : _9532;
            precise float _9536 = asfloat(_5503 ? _4977 : 1065353216u);
            precise float _9538 = _9518 * _7602;
            precise float _9542 = 1.33333337306976318359375f * _9521;
            precise float _9546 = clamp((_9521 == 0.0f) ? 0.0f : _9542, 0.0f, 1.0f);
            precise float _9547 = _7613 + ((_7938 || _7929) ? 0.0f : _7937);
            precise float _9550 = _2224 * _7463;
            precise float _9553 = ((_2224 == 0.0f) || _7805) ? 0.0f : _9550;
            precise float _9554 = _2204 * _7462;
            precise float _9557 = ((_2204 == 0.0f) || _7866) ? 0.0f : _9554;
            precise float _9558 = _9526 * _7602;
            precise float _9562 = _9530 * _7602;
            uint _9567 = 1224u + _294;
            precise float _9575 = asfloat(heap_bab(_284).Load<uint>(((_9567) >> 2u) * 4 + 0));
            precise float _9577 = _9535 * _9546;
            bool _9579 = _9546 == 0.0f;
            precise float _9581 = ((_9535 == 0.0f) || _9579) ? 0.0f : _9577;
            precise float _9583 = asfloat(_9281);
            precise float _9584 = asfloat(_4945);
            precise float _9585 = _9583 * _9584;
            precise float _9590 = asfloat(_9282);
            precise float _9591 = asfloat(_4946);
            precise float _9592 = _9590 * _9591;
            precise float _9598 = _9553 * _9546;
            precise float _9601 = ((_9553 == 0.0f) || _9579) ? 0.0f : _9598;
            precise float _9603 = asfloat(_9280);
            precise float _9604 = asfloat(_4944);
            precise float _9605 = _9603 * _9604;
            precise float _9611 = _9557 * _9546;
            precise float _9614 = ((_9557 == 0.0f) || _9579) ? 0.0f : _9611;
            precise float _9616 = asfloat(_4943);
            precise float _9617 = _9591 + _9616;
            precise float _9618 = asfloat(_4942);
            precise float _9619 = _9584 + _9618;
            precise float _9620 = asfloat(_4941);
            precise float _9621 = _9604 + _9620;
            precise float _9628 = _9617 + _7682;
            uint _9629 = asuint(_9628);
            precise float _9630 = _9619 + _7683;
            uint _9631 = asuint(_9630);
            precise float _9632 = min(_9581, 0.0f);
            bool _9640 = (asuint(_9575) & 2147483647u) > 2139095040u;
            precise float _9642 = (((asuint(_9581) & 2147483647u) > 2139095040u) || _9640) ? min(_9632, _9575) : max(_9632, min(max(_9581, 0.0f), _9575));
            precise float _9643 = min(_9601, 0.0f);
            precise float _9651 = (((asuint(_9601) & 2147483647u) > 2139095040u) || _9640) ? min(_9643, _9575) : max(_9643, min(max(_9601, 0.0f), _9575));
            precise float _9652 = min(_9614, 0.0f);
            precise float _9660 = (((asuint(_9614) & 2147483647u) > 2139095040u) || _9640) ? min(_9652, _9575) : max(_9652, min(max(_9614, 0.0f), _9575));
            precise float _9663 = _9642 * _7602;
            precise float _9667 = _1737 + _1716;
            _1670 = asuint(_9667);
            precise float _9668 = _9651 * _7602;
            precise float _9673 = _9660 * _7602;
            precise float _9677 = _9621 + _7684;
            uint _9678 = asuint(_9677);
            precise float _9679 = asfloat(_1207);
            precise float _9682 = mad(((_9651 == 0.0f) || _7605) ? 0.0f : _9668, _9536, mad(mad(mad(_9536, _9526, ((_7839 == 0.0f) || (_7833 == 0.0f)) ? 0.0f : _7853), _7602, _9531), _7682, mad(mad(((_9526 == 0.0f) || _7605) ? 0.0f : _9558, _9536, (_7625 || (_7618 == 0.0f)) ? 0.0f : _7629), _9616, ((_9590 == 0.0f) || (_9591 == 0.0f)) ? 0.0f : _9592)));
            precise float _9683 = mad(((_9642 == 0.0f) || _7605) ? 0.0f : _9663, _9536, mad(mad(mad(_9536, _9518, ((_7864 == 0.0f) || (_7834 == 0.0f)) ? 0.0f : _7880), _7602, _9547), _7683, mad(mad(((_9518 == 0.0f) || _7605) ? 0.0f : _9538, _9536, (_7625 || (_7613 == 0.0f)) ? 0.0f : _7624), _9618, ((_9583 == 0.0f) || (_9584 == 0.0f)) ? 0.0f : _9585)));
            precise float _9684 = mad(((_9660 == 0.0f) || _7605) ? 0.0f : _9673, _9536, mad(mad(mad(_9536, _9530, ((_7916 == 0.0f) || (_7848 == 0.0f)) ? 0.0f : _7932), _7602, _9520), _7684, mad(mad(((_9530 == 0.0f) || _7605) ? 0.0f : _9562, _9536, (_7625 || (_7623 == 0.0f)) ? 0.0f : _7633), _9620, ((_9603 == 0.0f) || (_9604 == 0.0f)) ? 0.0f : _9605)));
            precise float _9691 = (((_9629 | _9631) & 2147483647u) == 0u) ? asfloat(_9629 & _9631) : max(_9628, _9630);
            uint _9693 = asuint(_9691);
            precise float _9699 = (((_9693 | _9678) & 2147483647u) == 0u) ? asfloat(_9693 & _9678) : max(_9691, _9677);
            uint _9700 = asuint(_9699);
            precise float _9701 = asfloat(_5283);
            precise float _9710 = (((897988541u | _5283) & 2147483647u) == 0u) ? asfloat(897988541u & _5283) : max(9.9999999747524270787835121154785e-07f, _9701);
            precise float _9711 = asfloat(_5282);
            precise float _9718 = (((897988541u | _5282) & 2147483647u) == 0u) ? asfloat(897988541u & _5282) : max(9.9999999747524270787835121154785e-07f, _9711);
            precise float _9719 = asfloat(_5284);
            precise float _9726 = (((897988541u | _5284) & 2147483647u) == 0u) ? asfloat(897988541u & _5284) : max(9.9999999747524270787835121154785e-07f, _9719);
            if ((_9679 < _9667) ? (!(_1716 < _9679)) : true)
            {
                _1686 = _1685;
                _1688 = _1687;
                _1690 = _1689;
                _1692 = _1691;
                _1704 = _1703;
                _1706 = _1705;
                _1708 = _1707;
            }
            else
            {
                precise float _9729 = _9679 - _1716;
                precise float _9730 = 1.0f / _9710;
                precise float _9731 = (-1.44269502162933349609375f) * _9729;
                precise float _9733 = (_9729 == 0.0f) ? 0.0f : _9731;
                precise float _9734 = 1.0f / _9726;
                precise float _9735 = _9733 * _9701;
                bool _9736 = _9733 == 0.0f;
                precise float _9740 = _9733 * _9711;
                precise float _9744 = _9733 * _9719;
                precise float _9748 = 1.0f / _9718;
                precise float _9749 = exp2((_9736 || (_9701 == 0.0f)) ? 0.0f : _9735);
                precise float _9750 = exp2((_9736 || (_9711 == 0.0f)) ? 0.0f : _9740);
                precise float _9751 = exp2((_9736 || (_9719 == 0.0f)) ? 0.0f : _9744);
                precise float _9752 = 1.0f - _9749;
                precise float _9753 = 1.0f - _9750;
                precise float _9754 = _9752 * _9682;
                precise float _9758 = ((_9752 == 0.0f) || (_9682 == 0.0f)) ? 0.0f : _9754;
                precise float _9759 = asfloat(_1693);
                precise float _9760 = _9749 * _9759;
                precise float _9766 = 1.0f - _9751;
                precise float _9767 = _9753 * _9683;
                precise float _9771 = ((_9753 == 0.0f) || (_9683 == 0.0f)) ? 0.0f : _9767;
                precise float _9772 = _9758 * _9730;
                precise float _9777 = _9766 * _9684;
                precise float _9781 = ((_9766 == 0.0f) || (_9684 == 0.0f)) ? 0.0f : _9777;
                precise float _9782 = _9771 * _9748;
                precise float _9787 = asfloat(_1698);
                precise float _9788 = _9751 * _9787;
                precise float _9797 = _9781 * _9734;
                precise float _9802 = asfloat(_1696);
                precise float _9803 = _9750 * _9802;
                _1686 = 1u;
                _1688 = asuint(mad(((_9781 == 0.0f) || (_9734 == 0.0f)) ? 0.0f : _9797, _9787, asfloat(_1667)));
                _1690 = asuint(mad(((_9771 == 0.0f) || (_9748 == 0.0f)) ? 0.0f : _9782, _9802, asfloat(_1665)));
                _1692 = asuint(mad(((_9758 == 0.0f) || (_9730 == 0.0f)) ? 0.0f : _9772, _9759, asfloat(_1663)));
                _1704 = asuint(((_9751 == 0.0f) || (_9787 == 0.0f)) ? 0.0f : _9788);
                _1706 = asuint(((_9749 == 0.0f) || (_9759 == 0.0f)) ? 0.0f : _9760);
                _1708 = asuint(((_9750 == 0.0f) || (_9802 == 0.0f)) ? 0.0f : _9803);
            }
            precise float _9815 = (-1.44269502162933349609375f) * _1737;
            precise float _9817 = (_1737 == 0.0f) ? 0.0f : _9815;
            precise float _9818 = asfloat(_3502);
            precise float _9819 = 1.0f / _9818;
            bool _9820 = 0.0f < _9818;
            precise float _9821 = asfloat(_1683);
            precise float _9822 = _1716 - _9821;
            precise float _9823 = _9817 * _9701;
            bool _9824 = _9817 == 0.0f;
            precise float _9828 = _9817 * _9719;
            precise float _9832 = _9817 * _9711;
            precise float _9836 = 1.0f / _9710;
            precise float _9837 = asfloat(_3504);
            precise float _9838 = _9837 * _9819;
            bool _9840 = _9819 == 0.0f;
            precise float _9844 = asfloat(_3501);
            precise float _9845 = _9844 * _9819;
            precise float _9850 = exp2((_9824 || (_9701 == 0.0f)) ? 0.0f : _9823);
            precise float _9851 = exp2((_9824 || (_9711 == 0.0f)) ? 0.0f : _9832);
            precise float _9853 = asfloat(_1657) + 1.0f;
            precise float _9855 = exp2((_9824 || (_9719 == 0.0f)) ? 0.0f : _9828);
            precise float _9856 = 1.0f - _9850;
            _1658 = WaveReadLaneFirst(asuint(_9853));
            precise float _9857 = 1.0f / _9726;
            precise float _9858 = _9856 * _9682;
            precise float _9862 = ((_9856 == 0.0f) || (_9682 == 0.0f)) ? 0.0f : _9858;
            precise float _9863 = 1.0f - _9851;
            precise float _9864 = asfloat(_3503);
            precise float _9865 = _9864 * _9819;
            precise float _9870 = 1.0f - _9855;
            precise float _9871 = 1.0f / _9718;
            precise float _9872 = _9863 * _9683;
            precise float _9876 = ((_9863 == 0.0f) || (_9683 == 0.0f)) ? 0.0f : _9872;
            precise float _9877 = _9862 * _9836;
            precise float _9881 = ((_9862 == 0.0f) || (_9836 == 0.0f)) ? 0.0f : _9877;
            uint _9882 = asuint(_9881);
            precise float _9883 = _9870 * _9684;
            precise float _9887 = ((_9870 == 0.0f) || (_9684 == 0.0f)) ? 0.0f : _9883;
            precise float _9888 = 1.0f / _1224;
            precise float _9889 = asfloat(_1693);
            precise float _9891 = mad(_9881, _9889, asfloat(_1663));
            _1664 = asuint(_9891);
            precise float _9892 = _9850 * _9889;
            precise float _9896 = ((_9850 == 0.0f) || (_9889 == 0.0f)) ? 0.0f : _9892;
            _1695 = asuint(_9896);
            precise float _9897 = _9887 * _9857;
            precise float _9901 = ((_9887 == 0.0f) || (_9857 == 0.0f)) ? 0.0f : _9897;
            uint _9902 = asuint(_9901);
            precise float _9903 = _9876 * _9871;
            precise float _9907 = ((_9876 == 0.0f) || (_9871 == 0.0f)) ? 0.0f : _9903;
            uint _9908 = asuint(_9907);
            precise float _9911 = asfloat(_1698);
            precise float _9913 = mad(_9901, _9911, asfloat(_1667));
            _1668 = asuint(_9913);
            precise float _9920 = (((_9882 | _9908) & 2147483647u) == 0u) ? asfloat(_9882 & _9908) : max(_9881, _9907);
            uint _9922 = asuint(_9920);
            precise float _9928 = (((_9922 | _9902) & 2147483647u) == 0u) ? asfloat(_9922 & _9902) : max(_9920, _9901);
            uint _9929 = asuint(_9928);
            precise float _9930 = asfloat(_1696);
            precise float _9932 = mad(_9907, _9930, asfloat(_1665));
            _1666 = asuint(_9932);
            precise float _9933 = _9896 * _9896;
            precise float _9934 = _9855 * _9911;
            precise float _9938 = ((_9855 == 0.0f) || (_9911 == 0.0f)) ? 0.0f : _9934;
            _1699 = asuint(_9938);
            precise float _9948 = (((730643660u | _9929) & 2147483647u) == 0u) ? asfloat(730643660u & _9929) : max(9.9999999600419720025001879548654e-13f, _9928);
            precise float _9949 = _9667 * _9888;
            bool _9950 = _9667 == 0.0f;
            precise float _9954 = clamp((_9950 || (_9888 == 0.0f)) ? 0.0f : _9949, 0.0f, 1.0f);
            precise float _9955 = _9933 * _9933;
            precise float _9956 = _9851 * _9930;
            precise float _9960 = ((_9851 == 0.0f) || (_9930 == 0.0f)) ? 0.0f : _9956;
            _1697 = asuint(_9960);
            _1678 = asuint(mad(_9948, _1716, asfloat(_1677)));
            precise float _9964 = _9948 + asfloat(_1671);
            _1672 = asuint(_9964);
            _1680 = asuint(mad(asfloat(_9820 ? asuint(((_9837 == 0.0f) || _9840) ? 0.0f : _9838) : 0u), _9948, asfloat(_1679)));
            _1676 = asuint(mad(asfloat(_9820 ? asuint(((_9864 == 0.0f) || _9840) ? 0.0f : _9865) : 0u), _9948, asfloat(_1675)));
            _1674 = asuint(mad(asfloat(_9820 ? asuint(((_9844 == 0.0f) || _9840) ? 0.0f : _9845) : 0u), _9948, asfloat(_1673)));
            _1684 = asuint(mad(_9955, _9822, _9821));
            precise float _9976 = _9948 + asfloat(_1681);
            _1682 = asuint(_9976);
            uint _10218;
            if (1.0f > _9954)
            {
                precise float _9978 = _1361 + (-1.0f);
                uint _9982 = ((_135 + 2464u)) >> 2u;
                precise float4 _9995 = asfloat(heap_bab(_136).Load<uint4>(_9982 * 4 + 0));
                precise float _9996 = _9995.x;
                precise float _9997 = _9995.y;
                precise float _9999 = _9995.w;
                uint _10003 = ((_135 + 2480u)) >> 2u;
                precise float4 _10016 = asfloat(heap_bab(_136).Load<uint4>(_10003 * 4 + 0));
                precise float _10023 = _10016.w;
                precise float3 _10032 = asfloat(uint3(_800, _800, heap_bab(_136).Load<uint>(((((_135 + 2496u)) >> 2u) + 2u) * 4 + 0)));
                precise float _10033 = _10032.z;
                precise float _10042 = float(asuint(_10016.y));
                precise float _10043 = float(asuint(_10016.x));
                precise float _10044 = float(asuint(_10016.z));
                precise float _10045 = log2(mad(_9995.z, _9667, 1.0f));
                precise float _10046 = (-1.0f) + _10042;
                precise float _10048 = _10042 * _520;
                precise float _10052 = (-1.0f) + _10043;
                precise float _10054 = _10043 * _537;
                precise float _10058 = (-1.0f) + _10044;
                precise float _10060 = floor(((_10042 == 0.0f) || _1124) ? 0.0f : _10048);
                precise float _10062 = floor(((_10043 == 0.0f) || _1119) ? 0.0f : _10054);
                precise float _10064 = _9999 * _10045;
                precise float _10068 = ((_9999 == 0.0f) || (_10045 == 0.0f)) ? 0.0f : _10064;
                uint _10070 = asuint(_10046) | asuint(_10060);
                precise float _10075 = _1360 + (-1.0f);
                uint _10077 = asuint(_10052) | asuint(_10062);
                precise float _10082 = _10044 * _10068;
                precise float _10107 = floor(((_10044 == 0.0f) || (_10068 == 0.0f)) ? 0.0f : _10082);
                precise float _10109 = asfloat(_1709);
                precise float _10110 = 1.0f - _10109;
                uint _10114 = asuint(_10058) | asuint(_10107);
                precise float _10125 = (((_1695 | _1697) & 2147483647u) == 0u) ? asfloat(_1695 & _1697) : max(_9896, _9960);
                uint _10127 = asuint(_10125);
                uint _10134 = uint(int(((_10114 & 2147483647u) == 0u) ? asfloat(_10114) : min(_10058, _10107)));
                precise float _10135 = 1.0f - ((((_10127 | _1699) & 2147483647u) == 0u) ? asfloat(_10127 & _1699) : max(_10125, _9938));
                precise float _10152 = float(int(_10134));
                precise float _10153 = _9996 * _9667;
                precise float _10157 = _10033 * _10152;
                precise float _10161 = ((_10033 == 0.0f) || (_10152 == 0.0f)) ? 0.0f : _10157;
                precise float _10163 = _10023 * _10161;
                precise float _10169 = (-1.0f) + exp2(((_9996 == 0.0f) || _9950) ? 0.0f : _10153);
                precise float _10170 = _9997 * _10169;
                precise float _10176 = (-1.0f) + exp2(((_10023 == 0.0f) || (_10161 == 0.0f)) ? 0.0f : _10163);
                precise float _10177 = mad(clamp(((_9997 == 0.0f) || (_10169 == 0.0f)) ? 0.0f : _10170, 0.0f, 1.0f), mad(mad(_9954, _10075, 1.0f), _1359, -0.100000001490116119384765625f), 0.100000001490116119384765625f);
                precise float _10179 = (-0.0f) - asfloat(heap_bab(_136).Load<uint>((((_135 + 2512u)) >> 2u) * 4 + 0));
                precise float _10180 = mad(_10176, _10179, _9667);
                precise float _10186 = (-0.0f) - clamp(_10110, 0.0f, 1.0f);
                precise float _10188 = clamp(mad(_10186, _9954, heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1120u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp0, float3(_537, _520, _10068), 0.0f).x), 0.0f, 1.0f);
                precise float _10189 = mad(0.100000001490116119384765625f, _10135, 1.0f);
                precise float _10190 = mad(_9978, _10188, 1.0f);
                precise float _10191 = _10109 - _10188;
                precise float _10198 = heap_tex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 1696u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).Load(int4(uint3(uint(int(((_10077 & 2147483647u) == 0u) ? asfloat(_10077) : min(_10052, _10062))), uint(int(((_10070 & 2147483647u) == 0u) ? asfloat(_10070) : min(_10046, _10060))), _10134), 0u)).x - (((asuint(_10180) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _10180));
                precise float _10199 = _10190 * _10177;
                precise float _10203 = ((_10190 == 0.0f) || (_10177 == 0.0f)) ? 0.0f : _10199;
                precise float _10205 = _10189 * _10198;
                precise float _10209 = ((_10189 == 0.0f) || (_10198 == 0.0f)) ? 0.0f : _10205;
                uint _10212 = asuint(_10203) | asuint(_10209);
                _1710 = asuint(((asuint(_10191) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _10191));
                _10218 = asuint(((_10212 & 2147483647u) == 0u) ? asfloat(_10212) : min(_10203, _10209));
            }
            else
            {
                _1710 = _1709;
                _10218 = _1738;
            }
            _1713 = asuint((((1036831949u | _10218) & 2147483647u) == 0u) ? asfloat(1036831949u & _10218) : max(0.100000001490116119384765625f, asfloat(_10218)));
            if (_608)
            {
                uint _10227 = 576u + _760;
                uint _10236 = 592u + _760;
                precise float _10244 = asfloat(heap_bab(_750).Load<uint>(((_10236) >> 2u) * 4 + 0));
                uint _10245 = 596u + _760;
                precise float _10253 = asfloat(heap_bab(_750).Load<uint>(((_10245) >> 2u) * 4 + 0));
                precise float _10254 = 1.0f / asfloat(heap_bab(_750).Load<uint>(((_10227) >> 2u) * 4 + 0));
                precise float _10255 = 68.0f * _10244;
                precise float _10258 = (_10244 == 0.0f) ? 0.0f : _10255;
                precise float _10259 = asfloat(_1700);
                precise float _10260 = _10259 * _10254;
                bool _10262 = _10254 == 0.0f;
                precise float _10266 = _9667 * _10254;
                precise float _10272 = log2(mad(clamp(((_10259 == 0.0f) || _10262) ? 0.0f : _10260, 0.0f, 1.0f), _10253, 1.0f));
                precise float _10273 = log2(mad(clamp((_9950 || _10262) ? 0.0f : _10266, 0.0f, 1.0f), _10253, 1.0f));
                precise float _10274 = _10258 * _10272;
                bool _10275 = _10258 == 0.0f;
                precise float _10279 = _10258 * _10273;
                uint _10283 = uint(int((_10275 || (_10272 == 0.0f)) ? 0.0f : _10274));
                uint _10284 = uint(int((_10275 || (_10273 == 0.0f)) ? 0.0f : _10279));
                if (int(_10283) < int(_10284))
                {
                    bool _11614;
                    uint _10286 = 0u;
                    uint _10288 = _10283;
                    uint _10289;
                    bool _10320;
                    for (;;)
                    {
                        heap_rwtex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 384u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT))[uint3(_437, _438, _10288)] = float4(_9891, _9932, _9913, 0.0f);
                        heap_rwtex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 352u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT))[uint3(_437, _438, _10288)] = float4(_9896, _9960, _9938, 1.0f);
                        _10289 = 1u + _10288;
                        _10320 = _10289 == _10284;
                        if (_10320)
                        {
                            _11614 = false;
                            break;
                        }
                        else
                        {
                            uint _10287 = _10286 + 1u;
                            if (_10287 < 4096u)
                            {
                                _10286 = _10287;
                                _10288 = _10289;
                                continue;
                            }
                            else
                            {
                                _11614 = true;
                                break;
                            }
                        }
                    }
                    if (_11614)
                    {
                        _11600 = false;
                        _11620 = _1658;
                        _11622 = _800;
                        _11624 = _1664;
                        _11626 = _1666;
                        _11628 = _1668;
                        _11630 = _1670;
                        _11632 = _1672;
                        _11634 = _1674;
                        _11636 = _1676;
                        _11638 = _1678;
                        _11640 = _1680;
                        _11642 = _1682;
                        _11644 = _1684;
                        _11646 = _1686;
                        _11648 = _1688;
                        _11650 = _1690;
                        _11652 = _1692;
                        _11654 = _1695;
                        _11656 = _1697;
                        _11658 = _1699;
                        _11660 = _1704;
                        _11662 = _1706;
                        _11664 = _1708;
                        break;
                    }
                }
            }
            _1660 = _1659 + 1u;
            precise float _10335 = asfloat(_1702);
            _1662 = (_9667 > _1152) ? _1661 : asuint((((_1661 | _9700) & 2147483647u) == 0u) ? asfloat(_1661 & _9700) : max(asfloat(_1661), _9699));
            if ((int(_1660) > int(9999u)) ? false : (((0.0f < _10335) || (0.0f > _10335)) ? false : ((_9667 > _1133) ? false : ((_1223 >= _9938) ? ((_1223 >= _9960) ? (!(_1223 >= _9896)) : true) : true))))
            {
                uint _1656 = _1655 + 1u;
                if (_1656 < 4096u)
                {
                    _1655 = _1656;
                    _1657 = _1658;
                    _1659 = _1660;
                    _1661 = _1662;
                    _1663 = _1664;
                    _1665 = _1666;
                    _1667 = _1668;
                    _1669 = _1670;
                    _1671 = _1672;
                    _1673 = _1674;
                    _1675 = _1676;
                    _1677 = _1678;
                    _1679 = _1680;
                    _1681 = _1682;
                    _1683 = _1684;
                    _1685 = _1686;
                    _1687 = _1688;
                    _1689 = _1690;
                    _1691 = _1692;
                    _1693 = _1695;
                    _1696 = _1697;
                    _1698 = _1699;
                    _1700 = _1670;
                    _1701 = _1702;
                    _1703 = _1704;
                    _1705 = _1706;
                    _1707 = _1708;
                    _1709 = _1710;
                    _1711 = _1713;
                    _1714 = _1715;
                    continue;
                }
                else
                {
                    _11600 = false;
                    _11620 = _1658;
                    _11622 = _1662;
                    _11624 = _1664;
                    _11626 = _1666;
                    _11628 = _1668;
                    _11630 = _1670;
                    _11632 = _1672;
                    _11634 = _1674;
                    _11636 = _1676;
                    _11638 = _1678;
                    _11640 = _1680;
                    _11642 = _1682;
                    _11644 = _1684;
                    _11646 = _1686;
                    _11648 = _1688;
                    _11650 = _1690;
                    _11652 = _1692;
                    _11654 = _1695;
                    _11656 = _1697;
                    _11658 = _1699;
                    _11660 = _1704;
                    _11662 = _1706;
                    _11664 = _1708;
                    break;
                }
            }
            else
            {
                _11600 = true;
                _11620 = _1658;
                _11622 = _1662;
                _11624 = _1664;
                _11626 = _1666;
                _11628 = _1668;
                _11630 = _1670;
                _11632 = _1672;
                _11634 = _1674;
                _11636 = _1676;
                _11638 = _1678;
                _11640 = _1680;
                _11642 = _1682;
                _11644 = _1684;
                _11646 = _1686;
                _11648 = _1688;
                _11650 = _1690;
                _11652 = _1692;
                _11654 = _1695;
                _11656 = _1697;
                _11658 = _1699;
                _11660 = _1704;
                _11662 = _1706;
                _11664 = _1708;
                break;
            }
        }
        uint _11709;
        uint _11710;
        uint _11711;
        uint _11712;
        uint _11713;
        uint _11714;
        uint _11715;
        uint _11716;
        uint _11717;
        uint _11718;
        uint _11719;
        uint _11720;
        uint _11721;
        uint _11722;
        uint _11723;
        uint _11724;
        uint _11725;
        uint _11726;
        uint _11727;
        uint _11728;
        uint _11729;
        uint _11730;
        uint _11731;
        uint _11732;
        uint _11733;
        bool _11837;
        if (_11600)
        {
            _11709 = _11622;
            _11710 = _11624;
            _11711 = _11626;
            _11712 = _11628;
            _11713 = _11632;
            _11714 = _11634;
            _11715 = _11636;
            _11716 = _11638;
            _11717 = _11640;
            _11718 = _11642;
            _11719 = _11644;
            _11720 = _11646;
            _11721 = _11648;
            _11722 = _11650;
            _11723 = _11652;
            _11724 = _11654;
            _11725 = _11656;
            _11726 = _11658;
            _11727 = _1702;
            _11728 = _11660;
            _11729 = _11662;
            _11730 = _11664;
            _11731 = _11630;
            _11732 = _11620;
            _11733 = _11630;
            _11837 = true;
        }
        else
        {
            _11709 = _800;
            _11710 = _800;
            _11711 = _800;
            _11712 = _800;
            _11713 = _800;
            _11714 = _800;
            _11715 = _800;
            _11716 = _800;
            _11717 = _800;
            _11718 = _800;
            _11719 = _800;
            _11720 = _800;
            _11721 = _800;
            _11722 = _800;
            _11723 = _800;
            _11724 = _800;
            _11725 = _800;
            _11726 = _800;
            _11727 = _800;
            _11728 = _800;
            _11729 = _800;
            _11730 = _800;
            _11731 = _800;
            _11732 = _800;
            _11733 = _800;
            _11837 = false;
        }
        _10349 = _11709;
        _10350 = _11710;
        _10351 = _11711;
        _10352 = _11712;
        _10353 = _11713;
        _10354 = _11714;
        _10355 = _11715;
        _10356 = _11716;
        _10357 = _11717;
        _10358 = _11718;
        _10359 = _11719;
        _10360 = _11720;
        _10361 = _11721;
        _10362 = _11722;
        _10363 = _11723;
        _10364 = _11724;
        _10365 = _11725;
        _10366 = _11726;
        _10367 = _11727;
        _10368 = _11728;
        _10369 = _11729;
        _10370 = _11730;
        _10371 = _11731;
        _10372 = _11732;
        _10373 = _11733;
        _11598 = _11837;
    }
    if (_11598)
    {
        bool _11616;
        if (_608)
        {
            uint _10374 = 576u + _760;
            uint _10382 = 592u + _760;
            precise float _10389 = asfloat(heap_bab(_750).Load<uint>(((_10382) >> 2u) * 4 + 0));
            uint _10390 = 596u + _760;
            precise float _10397 = asfloat(heap_bab(_750).Load<uint>(((_10390) >> 2u) * 4 + 0));
            precise float _10398 = 1.0f / asfloat(heap_bab(_750).Load<uint>(((_10374) >> 2u) * 4 + 0));
            precise float _10399 = asfloat(_10373);
            precise float _10400 = _10399 * _10398;
            bool _10402 = _10398 == 0.0f;
            precise float _10407 = 68.0f * _10389;
            precise float _10409 = (_10389 == 0.0f) ? 0.0f : _10407;
            precise float _10410 = log2(mad(clamp(((_10399 == 0.0f) || _10402) ? 0.0f : _10400, 0.0f, 1.0f), _10397, 1.0f));
            precise float _10411 = _10409 * _10410;
            bool _10412 = _10409 == 0.0f;
            uint _10416 = uint(int((_10412 || (_10410 == 0.0f)) ? 0.0f : _10411));
            bool _11841;
            if (int(68u) > int(_10416))
            {
                precise float _10418 = _1133 * _10398;
                precise float _10424 = log2(mad(clamp(((_1133 == 0.0f) || _10402) ? 0.0f : _10418, 0.0f, 1.0f), _10397, 1.0f));
                precise float _10425 = _10409 * _10424;
                uint _10429 = uint(int((_10412 || (_10424 == 0.0f)) ? 0.0f : _10425));
                bool _11618;
                uint _10430 = 0u;
                uint _10432 = _10416;
                uint _10433;
                bool _10471;
                for (;;)
                {
                    heap_rwtex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 384u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT))[uint3(_437, _438, _10432)] = float4(asfloat(_10350), asfloat(_10351), asfloat(_10352), 0.0f);
                    heap_rwtex3d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 352u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT))[uint3(_437, _438, _10432)] = float4(asfloat(_10364), asfloat(_10365), asfloat(_10366), asfloat((int(_10432) > int(_10429)) ? 0u : 1065353216u));
                    _10433 = 1u + _10432;
                    _10471 = 68u == _10433;
                    if (_10471)
                    {
                        _11618 = true;
                        break;
                    }
                    else
                    {
                        uint _10431 = _10430 + 1u;
                        if (_10431 < 4096u)
                        {
                            _10430 = _10431;
                            _10432 = _10433;
                            continue;
                        }
                        else
                        {
                            _11618 = false;
                            break;
                        }
                    }
                }
                bool _11840;
                if (_11618)
                {
                    _11840 = true;
                }
                else
                {
                    _11840 = false;
                }
                _11841 = _11840;
            }
            else
            {
                _11841 = true;
            }
            _11616 = _11841;
        }
        else
        {
            _11616 = true;
        }
        if (_11616)
        {
            precise float _10473 = 1.0f - _1223;
            precise float _10475 = asfloat(_10365) - _1223;
            precise float _10477 = asfloat(_10366) - _1223;
            precise float _10479 = asfloat(_10369) - _1223;
            precise float _10481 = asfloat(_10370) - _1223;
            precise float _10482 = 1.0f / _10473;
            uint _10484 = WaveReadLaneFirst(asuint(_10482));
            uint _10485 = 56u + _214;
            uint _10495 = (_10484 >> 23u) & 255u;
            bool _10499 = _10495 == 255u;
            bool _10500 = (_10484 & 8388607u) == 0u;
            uint _10505 = _10499 ? 9u : ((_10495 == 0u) ? (_10500 ? 6u : 7u) : 8u);
            precise float _10518 = asfloat(_10364) - _1223;
            precise float _10520 = asfloat(_10368) - _1223;
            precise float _10523 = asfloat((((516u >> (((!_10500) && _10499) ? uint((_10484 & 4194304u) != 0u) : (((_10484 >> 31u) != 0u) ? (11u - _10505) : _10505))) & 1u) != 0u) ? (_10484 & 2147483647u) : _10484);
            precise float _10524 = _10523 * _10481;
            bool _10525 = _10523 == 0.0f;
            precise float _10531 = _10523 * _10518;
            precise float _10535 = clamp((_10525 || (_10518 == 0.0f)) ? 0.0f : _10531, 0.0f, 1.0f);
            precise float _10537 = _10523 * _10477;
            precise float _10541 = clamp((_10525 || (_10477 == 0.0f)) ? 0.0f : _10537, 0.0f, 1.0f);
            precise float _10543 = _10523 * _10475;
            precise float _10547 = clamp((_10525 || (_10475 == 0.0f)) ? 0.0f : _10543, 0.0f, 1.0f);
            precise float _10549 = _10523 * _10479;
            precise float _10555 = _10523 * _10520;
            precise float _10561 = asfloat(_10371);
            uint _10740;
            uint _10741;
            uint _10742;
            uint _10743;
            uint _10744;
            uint _10745;
            uint _10746;
            uint _10747;
            uint _10748;
            if ((asfloat(heap_bab(_203).Load<uint>(((_10485) >> 2u) * 4 + 0)) < _10561) ? (!(0.0f < asfloat(_10367))) : true)
            {
                _10740 = asuint(_10541);
                _10741 = asuint(_10547);
                _10742 = _10350;
                _10743 = _10351;
                _10744 = _10352;
                _10745 = _10353;
                _10746 = _10356;
                _10747 = _10359;
                _10748 = asuint(_10535);
            }
            else
            {
                uint _10567 = 1772u + _294;
                uint _10576 = 1776u + _294;
                uint _10585 = 1760u + _294;
                uint _10594 = 1764u + _294;
                precise float4 _10619 = heap_tex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_113 + 608u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT)).SampleLevel(samp0, float2(mad(asfloat(heap_bab(_284).Load<uint>(((_10585) >> 2u) * 4 + 0)), mad(_10561, _609, _883), asfloat(heap_bab(_284).Load<uint>(((_10567) >> 2u) * 4 + 0))), mad(asfloat(heap_bab(_284).Load<uint>(((_10594) >> 2u) * 4 + 0)), mad(_10561, _610, _836), asfloat(heap_bab(_284).Load<uint>(((_10576) >> 2u) * 4 + 0)))), 0.0f);
                precise float _10621 = _10619.x;
                precise float _10622 = _10619.y;
                precise float _10623 = _10619.z;
                uint _10626 = ((_135 + 2576u)) >> 2u;
                precise float2 _10633 = asfloat(heap_bab(_136).Load<uint2>(_10626 * 4 + 0));
                uint _10644 = asuint(asfloat(table_lists.Load<uint>((((((_113 + 192u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
                bool _10646 = (_10644 >> 31u) != 0u;
                uint _10649 = min((_10646 ? HEAP_VIEW_SLOT : _10644), NULL_SLOT);
                uint _10659 = _10646 ? (_10644 << 4u) : asuint(asfloat(view_shifts.Load<uint>((((min(_10644, 2097151u) << 2u)) >> 2u) * 4 + 0)));
                uint _10660 = 8u + _10659;
                precise float _10667 = asfloat(heap_bab(_10649).Load<uint>(((_10660) >> 2u) * 4 + 0));
                precise float _10669 = clamp(mad(_10561, _10633.x, _10633.y), 0.0f, 1.0f);
                uint _10670 = asuint(_10669);
                precise float _10678 = (((1028443341u | _10670) & 2147483647u) == 0u) ? asfloat(1028443341u & _10670) : max(0.0500000007450580596923828125f, _10669);
                precise float _10679 = _10667 * _10621;
                bool _10680 = _10667 == 0.0f;
                precise float _10683 = (_10680 || (_10621 == 0.0f)) ? 0.0f : _10679;
                uint _10684 = asuint(_10683);
                precise float _10685 = _10667 * _10622;
                precise float _10688 = (_10680 || (_10622 == 0.0f)) ? 0.0f : _10685;
                uint _10689 = asuint(_10688);
                precise float _10690 = _10667 * _10623;
                precise float _10693 = (_10680 || (_10623 == 0.0f)) ? 0.0f : _10690;
                uint _10694 = asuint(_10693);
                precise float _10695 = _10683 * _10535;
                precise float _10700 = _10688 * _10547;
                precise float _10705 = _10693 * _10541;
                precise float _10716 = (((_10684 | _10689) & 2147483647u) == 0u) ? asfloat(_10684 & _10689) : max(_10683, _10688);
                uint _10718 = asuint(_10716);
                precise float _10724 = (((_10718 | _10694) & 2147483647u) == 0u) ? asfloat(_10718 & _10694) : max(_10716, _10693);
                precise float _10738 = _10724 + asfloat(_10353);
                _10740 = 0u;
                _10741 = 0u;
                _10742 = asuint(mad(((_10683 == 0.0f) || (_10535 == 0.0f)) ? 0.0f : _10695, _10678, asfloat(_10350)));
                _10743 = asuint(mad(((_10688 == 0.0f) || (_10547 == 0.0f)) ? 0.0f : _10700, _10678, asfloat(_10351)));
                _10744 = asuint(mad(((_10693 == 0.0f) || (_10541 == 0.0f)) ? 0.0f : _10705, _10678, asfloat(_10352)));
                _10745 = asuint(_10738);
                _10746 = asuint(mad(_10724, _10561, asfloat(_10356)));
                _10747 = _10371;
                _10748 = 0u;
            }
            precise float _10751 = _815 + _815;
            bool _10752 = (0u != _10360) || (0u == _1208);
            precise float _10757 = asfloat(_10747);
            uint _10759 = _10747 | _422;
            uint _10811;
            uint _10812;
            uint _10813;
            if (_10751 > _421)
            {
                uint _10772 = ((_135 + 2576u)) >> 2u;
                precise float2 _10779 = asfloat(heap_bab(_136).Load<uint2>(_10772 * 4 + 0));
                precise float _10783 = clamp(mad(_421, _10779.x, _10779.y), 0.0f, 1.0f);
                uint _10784 = asuint(_10783);
                precise float _10791 = (((1028443341u | _10784) & 2147483647u) == 0u) ? asfloat(1028443341u & _10784) : max(0.0500000007450580596923828125f, _10783);
                precise float _10792 = asfloat(_10748);
                precise float _10793 = _10791 * _10792;
                bool _10794 = _10791 == 0.0f;
                precise float _10799 = asfloat(_10741);
                precise float _10800 = _10791 * _10799;
                precise float _10805 = asfloat(_10740);
                precise float _10806 = _10791 * _10805;
                _10811 = asuint((_10794 || (_10805 == 0.0f)) ? 0.0f : _10806);
                _10812 = asuint((_10794 || (_10799 == 0.0f)) ? 0.0f : _10800);
                _10813 = asuint((_10794 || (_10792 == 0.0f)) ? 0.0f : _10793);
            }
            else
            {
                _10811 = _10740;
                _10812 = _10741;
                _10813 = _10748;
            }
            precise float _10814 = asfloat(_10745);
            precise float _10815 = 1.0f / _10814;
            bool _10816 = 0.0f < _10814;
            precise float _10817 = asfloat(_10358);
            precise float _10818 = 1.0f / _10817;
            bool _10819 = 0.0f < _10817;
            precise float _10828 = asfloat(_10746);
            precise float _10829 = _10828 * _10815;
            precise float _10835 = asfloat(_10357);
            precise float _10836 = _10835 * _10818;
            bool _10838 = _10818 == 0.0f;
            uint _10842 = _10816 ? asuint(((_10828 == 0.0f) || (_10815 == 0.0f)) ? 0.0f : _10829) : _10746;
            precise float _10845 = asfloat(_10355);
            precise float _10846 = _10845 * _10818;
            precise float _10851 = asfloat(_10354);
            precise float _10852 = _10851 * _10818;
            precise float _10858 = 0.5f - _537;
            uint _10862 = ((_135 + 2576u)) >> 2u;
            precise float2 _10869 = asfloat(heap_bab(_136).Load<uint2>(_10862 * 4 + 0));
            uint _10875 = ((_715 + 416u)) >> 2u;
            uint4 _row36 = heap_bab(_716).Load<uint4>((_10875 + 0u) * 4 + 0);
            precise float4 _10885 = asfloat(uint4(_row36.x, _row36.y, _800, _row36.w));
            precise float _10886 = _10885.x;
            precise float _10887 = _10885.y;
            precise float _10888 = _10885.w;
            uint _10891 = ((_715 + 432u)) >> 2u;
            uint4 _row37 = heap_bab(_716).Load<uint4>((_10891 + 0u) * 4 + 0);
            precise float4 _10901 = asfloat(uint4(_row37.x, _row37.y, _800, _row37.w));
            uint _10907 = ((_715 + 448u)) >> 2u;
            uint4 _row38 = heap_bab(_716).Load<uint4>((_10907 + 0u) * 4 + 0);
            precise float4 _10917 = asfloat(uint4(_row38.x, _row38.y, _800, _row38.w));
            uint _10924 = ((_715 + 464u)) >> 2u;
            uint4 _row39 = heap_bab(_716).Load<uint4>((_10924 + 0u) * 4 + 0);
            precise float4 _10934 = asfloat(uint4(_row39.x, _row39.y, _800, _row39.w));
            precise float _10940 = asfloat((_10816 || (0.0f > _10814)) ? _10842 : ((_10757 > _1209) ? asuint(((_10759 & 2147483647u) == 0u) ? asfloat(_10759) : min(_10757, _421)) : _422));
            uint _10952 = asuint(asfloat(table_lists.Load<uint>((((((_113 + 192u) >> 5u) << 2u)) >> 2u) * 4 + 0)));
            bool _10954 = (_10952 >> 31u) != 0u;
            uint _10957 = min((_10954 ? HEAP_VIEW_SLOT : _10952), NULL_SLOT);
            uint _10967 = _10954 ? (_10952 << 4u) : asuint(asfloat(view_shifts.Load<uint>((((min(_10952, 2097151u) << 2u)) >> 2u) * 4 + 0)));
            uint _10968 = 4u + _10967;
            precise float _10975 = asfloat(heap_bab(_10957).Load<uint>(((_10968) >> 2u) * 4 + 0));
            precise float _10976 = 0.5f - _520;
            precise float _10978 = mad(_10940, _609, _883) + asfloat(_10819 ? asuint(((_10835 == 0.0f) || _10838) ? 0.0f : _10836) : 0u);
            precise float _10980 = mad(_10940, _610, _836) + asfloat(_10819 ? asuint(((_10845 == 0.0f) || _10838) ? 0.0f : _10846) : 0u);
            precise float _10981 = 1.0f / ((((1065353216u | _10372) & 2147483647u) == 0u) ? asfloat(1065353216u & _10372) : max(1.0f, asfloat(_10372)));
            precise float _10983 = mad(_10940, _611, _838) + asfloat(_10819 ? asuint(((_10851 == 0.0f) || _10838) ? 0.0f : _10852) : 0u);
            precise float _10984 = _733 + _10978;
            precise float _10985 = _734 + _10980;
            precise float _10986 = _735 + _10983;
            precise float _10989 = clamp(mad(asfloat(_1207), _10869.x, _10869.y), 0.0f, 1.0f);
            uint _10990 = asuint(_10989);
            precise float _10991 = _10814 * _10981;
            precise float _10996 = _10888 * _10984;
            bool _10998 = _10984 == 0.0f;
            precise float _11001 = _10886 * _10984;
            precise float _11005 = _10887 * _10984;
            precise float _11015 = (((1028443341u | _10990) & 2147483647u) == 0u) ? asfloat(1028443341u & _10990) : max(0.0500000007450580596923828125f, _10989);
            precise float _11019 = asfloat(_10742);
            precise float _11020 = _10975 * _11019;
            bool _11021 = _10975 == 0.0f;
            precise float _11024 = (_11021 || (_11019 == 0.0f)) ? 0.0f : _11020;
            precise float _11025 = asfloat(_10752 ? asuint(clamp((_10525 || (_10479 == 0.0f)) ? 0.0f : _10549, 0.0f, 1.0f)) : _10748);
            precise float _11026 = _11015 * _11025;
            bool _11027 = _11015 == 0.0f;
            precise float _11034 = asfloat(_10752 ? asuint(clamp((_10525 || (_10520 == 0.0f)) ? 0.0f : _10555, 0.0f, 1.0f)) : _10740);
            precise float _11035 = _11015 * _11034;
            precise float _11039 = asfloat(_10752 ? asuint(clamp((_10525 || (_10481 == 0.0f)) ? 0.0f : _10524, 0.0f, 1.0f)) : _10741);
            precise float _11040 = _11015 * _11039;
            precise float _11044 = _10934.w + mad(_10917.w, _10986, mad(_10901.w, _10985, ((_10888 == 0.0f) || _10998) ? 0.0f : _10996));
            precise float _11045 = _10934.x + mad(_10917.x, _10986, mad(_10901.x, _10985, ((_10886 == 0.0f) || _10998) ? 0.0f : _11001));
            precise float _11046 = _10934.y + mad(_10917.y, _10986, mad(_10901.y, _10985, ((_10887 == 0.0f) || _10998) ? 0.0f : _11005));
            precise float _11047 = asfloat(_10743);
            precise float _11048 = _10975 * _11047;
            precise float _11051 = (_11021 || (_11047 == 0.0f)) ? 0.0f : _11048;
            precise float _11052 = asfloat(_10744);
            precise float _11053 = _10975 * _11052;
            precise float _11056 = (_11021 || (_11052 == 0.0f)) ? 0.0f : _11053;
            precise float _11057 = 1.0f / _11044;
            precise float _11058 = asfloat(_10752 ? _10363 : _10742);
            precise float _11059 = _10975 * _11058;
            precise float _11063 = asfloat(_10752 ? _10362 : _10743);
            precise float _11064 = _10975 * _11063;
            precise float _11068 = asfloat(_10752 ? _10361 : _10744);
            precise float _11069 = _10975 * _11068;
            heap_rwtex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 512u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT))[uint2(_402, _401)] = float4(_11024, _11051, _11056, 0.0f);
            precise float _11088 = 0.7153999805450439453125f * _11051;
            heap_rwtex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 448u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT))[uint2(_402, _401)] = float4((_11021 || (_11058 == 0.0f)) ? 0.0f : _11059, (_11021 || (_11063 == 0.0f)) ? 0.0f : _11064, (_11021 || (_11068 == 0.0f)) ? 0.0f : _11069, 0.0f);
            precise float _11106 = asfloat(_10813);
            precise float _11107 = asfloat(_10812);
            precise float _11108 = asfloat(_10811);
            heap_rwtex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 320u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT))[uint2(_402, _401)] = float4(_11106, _11107, _11108, 0.0f);
            precise float _11124 = _11045 * _11057;
            bool _11126 = _11057 == 0.0f;
            precise float _11129 = _11046 * _11057;
            heap_rwtex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 288u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT))[uint2(_402, _401)] = float4((_11027 || (_11025 == 0.0f)) ? 0.0f : _11026, (_11027 || (_11039 == 0.0f)) ? 0.0f : _11040, (_11027 || (_11034 == 0.0f)) ? 0.0f : _11035, 0.0f);
            precise float _11167 = (((_10813 | _10812) & 2147483647u) == 0u) ? asfloat(_10813 & _10812) : max(_11106, _11107);
            uint _11169 = asuint(_11167);
            heap_rwtex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 480u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT))[uint2(_402, _401)] = float4(mad(0.5f, ((_11045 == 0.0f) || _11126) ? 0.0f : _11124, _10858), mad(-0.5f, ((_11046 == 0.0f) || _11126) ? 0.0f : _11129, _10976), asfloat(_10842), ((_10814 == 0.0f) || (_10981 == 0.0f)) ? 0.0f : _10991);
            uint _11200 = min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 576u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT);
            heap_rwtex2d(_11200)[uint2(_402, _401)] = float4((((897988541u | _10349) & 2147483647u) == 0u) ? asfloat(897988541u & _10349) : max(9.9999999747524270787835121154785e-07f, asfloat(_10349)), heap_rwtex2d(_11200)[uint2(_402, _401)].yzw);
            uint _11219 = min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 416u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT);
            precise float4 _11222 = heap_rwtex2d(_11219)[uint2(_402, _401)];
            heap_rwtex2d(_11219)[uint2(_402, _401)] = float4(mad(_11222.x, (((_11169 | _10811) & 2147483647u) == 0u) ? asfloat(_11169 & _10811) : max(_11167, _11108), mad(0.07209999859333038330078125f, _11056, mad(0.2125000059604644775390625f, _11024, (_11051 == 0.0f) ? 0.0f : _11088))), _11222.yzw);
            heap_rwtex2d(min(asuint(asfloat(table_lists.Load<uint>((((((_112 + 544u) >> 5u) << 2u)) >> 2u) * 4 + 0))), NULL_SLOT))[uint2(_402, _401)] = 0.0f.xxxx;
            return;
        }
    }
}

[WaveSize(32)]
[numthreads(32, 1, 1)]
void main(SPIRV_Cross_Input stage_input)
{
    gl_WorkGroupID = stage_input.gl_WorkGroupID;
    gl_LocalInvocationIndex = stage_input.gl_LocalInvocationIndex;
    comp_main();
}
