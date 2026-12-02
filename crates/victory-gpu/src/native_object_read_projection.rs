const OP:&[(usize,usize,&str)]=&[
(122,123,r###"  %srcBody = mul i32 %objOrdinal, 116
  %objAddr0 = add i32 %srcBody, 256
  %objAddr64 = add i32 %objAddr0, 64
  %objAddr80 = add i32 %objAddr0, 80
  %objAddr84 = add i32 %objAddr0, 84
  %objAddr92 = add i32 %objAddr0, 92
  %objAddr96 = add i32 %objAddr0, 96
  %objAddr112 = add i32 %objAddr0, 112"###),
(264,264,r###"  %srcBits0 = bitcast float %138 to i32
  %srcBits1 = bitcast float %139 to i32
  %srcBits2 = bitcast float %140 to i32
  %srcHalf2 = shl i32 %109, 1
  %srcIndex16 = or i32 %104, %srcHalf2
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr64, i32 undef, i32 %srcBits0, i32 %srcBits1, i32 %srcBits2, i32 %srcIndex16, i8 15, i32 4)
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr80, i32 undef, i32 %108, i32 undef, i32 undef, i32 undef, i8 1, i32 4)"###),
(573,573,r###"  %srcLane331 = icmp eq i32 %objOrdinal, 0
  br i1 %srcLane331, label %srcSave331, label %srcDone331
srcSave331:
  %srcW407 = extractvalue %dx.types.ResRet.f32 %407, 0
  %srcB407 = bitcast float %srcW407 to i32
  %srcW410 = extractvalue %dx.types.ResRet.f32 %410, 0
  %srcB410 = bitcast float %srcW410 to i32
  %srcW413 = extractvalue %dx.types.ResRet.f32 %413, 0
  %srcB413 = bitcast float %srcW413 to i32
  %srcW416 = extractvalue %dx.types.ResRet.f32 %416, 0
  %srcB416 = bitcast float %srcW416 to i32
  %srcW418 = extractvalue %dx.types.ResRet.f32 %418, 0
  %srcB418 = bitcast float %srcW418 to i32
  %srcW420 = extractvalue %dx.types.ResRet.f32 %420, 0
  %srcB420 = bitcast float %srcW420 to i32
  %srcW427 = extractvalue %dx.types.ResRet.f32 %427, 0
  %srcB427 = bitcast float %srcW427 to i32
  %srcW429 = extractvalue %dx.types.ResRet.f32 %429, 0
  %srcB429 = bitcast float %srcW429 to i32
  %srcW431 = extractvalue %dx.types.ResRet.f32 %431, 0
  %srcB431 = bitcast float %srcW431 to i32
  %srcW433 = extractvalue %dx.types.ResRet.f32 %433, 0
  %srcB433 = bitcast float %srcW433 to i32
  %srcW435 = extractvalue %dx.types.ResRet.f32 %435, 0
  %srcB435 = bitcast float %srcW435 to i32
  %srcW437 = extractvalue %dx.types.ResRet.f32 %437, 0
  %srcB437 = bitcast float %srcW437 to i32
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 8, i32 undef, i32 %srcB407, i32 %srcB410, i32 %srcB413, i32 %srcB416, i8 15, i32 4)
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 24, i32 undef, i32 %srcB418, i32 %srcB420, i32 %srcB427, i32 %srcB429, i8 15, i32 4)
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 40, i32 undef, i32 %srcB431, i32 %srcB433, i32 %srcB435, i32 %srcB437, i8 15, i32 4)
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 0, i32 undef, i32 1396919347, i32 undef, i32 undef, i32 undef, i8 1, i32 4)
  br label %srcDone331
srcDone331:"###),
(968,968,r###"  %srcLane775 = icmp eq i32 %objOrdinal, 0
  br i1 %srcLane775, label %srcSave775, label %srcDone775
srcSave775:
  %srcW813 = extractvalue %dx.types.ResRet.f32 %813, 0
  %srcB813 = bitcast float %srcW813 to i32
  %srcW816 = extractvalue %dx.types.ResRet.f32 %816, 0
  %srcB816 = bitcast float %srcW816 to i32
  %srcW819 = extractvalue %dx.types.ResRet.f32 %819, 0
  %srcB819 = bitcast float %srcW819 to i32
  %srcW822 = extractvalue %dx.types.ResRet.f32 %822, 0
  %srcB822 = bitcast float %srcW822 to i32
  %srcW824 = extractvalue %dx.types.ResRet.f32 %824, 0
  %srcB824 = bitcast float %srcW824 to i32
  %srcW826 = extractvalue %dx.types.ResRet.f32 %826, 0
  %srcB826 = bitcast float %srcW826 to i32
  %srcW801 = extractvalue %dx.types.ResRet.f32 %801, 0
  %srcB801 = bitcast float %srcW801 to i32
  %srcW803 = extractvalue %dx.types.ResRet.f32 %803, 0
  %srcB803 = bitcast float %srcW803 to i32
  %srcW805 = extractvalue %dx.types.ResRet.f32 %805, 0
  %srcB805 = bitcast float %srcW805 to i32
  %srcW807 = extractvalue %dx.types.ResRet.f32 %807, 0
  %srcB807 = bitcast float %srcW807 to i32
  %srcW809 = extractvalue %dx.types.ResRet.f32 %809, 0
  %srcB809 = bitcast float %srcW809 to i32
  %srcW811 = extractvalue %dx.types.ResRet.f32 %811, 0
  %srcB811 = bitcast float %srcW811 to i32
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 56, i32 undef, i32 %srcB813, i32 %srcB816, i32 %srcB819, i32 %srcB822, i8 15, i32 4)
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 72, i32 undef, i32 %srcB824, i32 %srcB826, i32 %srcB801, i32 %srcB803, i8 15, i32 4)
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 88, i32 undef, i32 %srcB805, i32 %srcB807, i32 %srcB809, i32 %srcB811, i8 15, i32 4)
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 4, i32 undef, i32 1396919348, i32 undef, i32 undef, i32 undef, i8 1, i32 4)
  br label %srcDone775
srcDone775:"###),
(2184,2184,r###"  call void @dx.op.rawBufferStore.f32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr96, i32 undef, float %1860, float %1838, float %2009, float %2006, i8 15, i32 4)
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr112, i32 undef, i32 1396919346, i32 undef, i32 undef, i32 undef, i8 1, i32 4)"###),
(2242,2242,r###"  %srcOffset1 = add i32 %2085, 1
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr84, i32 undef, i32 %srcOffset1, i32 %2088, i32 undef, i32 undef, i8 3, i32 4)"###),
(2330,2330,r###"  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr92, i32 undef, i32 2, i32 undef, i32 undef, i32 undef, i8 1, i32 4)"###),
];
pub(super) fn apply(old:&str)->String{
 let l:Vec<_>=old.lines().collect();let mut pos=0;let mut out=Vec::new();
 for &(a,b,insert) in OP{out.extend_from_slice(&l[pos..a]);if !insert.is_empty(){out.push(insert)}pos=b;}
 out.extend_from_slice(&l[pos..]);attach_mesh_view_probe(out.join("\n").replace(", %1235 ]",", %mvDone ]"))
}

fn is_viewport_definition(line: &str) -> bool {
    let mut tokens = line.split_ascii_whitespace();
    // Numeric SSA result at the viewport probe site in the hash-checked input.
    matches!(
        (tokens.next(), tokens.next(), tokens.next(), tokens.next(),
         tokens.next(), tokens.next(), tokens.next(), tokens.next()),
        (Some("%2036"), Some("="), Some("bitcast"), Some("float"),
         Some(operand), Some("to"), Some("i32"), None)
        if operand.strip_prefix('%').is_some_and(|id|
            !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
    )
}

fn attach_mesh_view_probe(mut text: String) -> String {
    let mut offset = 0;
    let mut insertion = None;
    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        if is_viewport_definition(body) && insertion.replace(offset + body.len()).is_some() {
            // The caller's patched-IR hash rejects an uninstrumented result.
            return text;
        }
        offset += line.len();
    }
    if let Some(insertion) = insertion {
        // Leave the full instruction intact; it comes from the local shader.
        text.insert_str(insertion, MESH_VIEW_PROBE);
    }
    text
}

const MESH_VIEW_PROBE: &str = r###"
  %mvLane = icmp eq i32 %objOrdinal, 0
  br i1 %mvLane, label %mvSave, label %mvDone
mvSave:
  %mv22_0 = extractvalue %dx.types.CBufRet.i32 %1474, 0
  %mv22_1 = extractvalue %dx.types.CBufRet.i32 %1474, 1
  %mv22_2 = extractvalue %dx.types.CBufRet.i32 %1474, 2
  %mv22_3 = extractvalue %dx.types.CBufRet.i32 %1474, 3
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 128, i32 undef, i32 %mv22_0, i32 %mv22_1, i32 %mv22_2, i32 %mv22_3, i8 15, i32 4)
  %mv23_0 = extractvalue %dx.types.CBufRet.i32 %1479, 0
  %mv23_1 = extractvalue %dx.types.CBufRet.i32 %1479, 1
  %mv23_2 = extractvalue %dx.types.CBufRet.i32 %1479, 2
  %mv23_3 = extractvalue %dx.types.CBufRet.i32 %1479, 3
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 144, i32 undef, i32 %mv23_0, i32 %mv23_1, i32 %mv23_2, i32 %mv23_3, i8 15, i32 4)
  %mv24_0 = extractvalue %dx.types.CBufRet.i32 %1484, 0
  %mv24_1 = extractvalue %dx.types.CBufRet.i32 %1484, 1
  %mv24_2 = extractvalue %dx.types.CBufRet.i32 %1484, 2
  %mv24_3 = extractvalue %dx.types.CBufRet.i32 %1484, 3
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 160, i32 undef, i32 %mv24_0, i32 %mv24_1, i32 %mv24_2, i32 %mv24_3, i8 15, i32 4)
  %mv25_0 = extractvalue %dx.types.CBufRet.i32 %1489, 0
  %mv25_1 = extractvalue %dx.types.CBufRet.i32 %1489, 1
  %mv25_2 = extractvalue %dx.types.CBufRet.i32 %1489, 2
  %mv25_3 = extractvalue %dx.types.CBufRet.i32 %1489, 3
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 176, i32 undef, i32 %mv25_0, i32 %mv25_1, i32 %mv25_2, i32 %mv25_3, i8 15, i32 4)
  %mv26_0 = extractvalue %dx.types.CBufRet.i32 %1399, 0
  %mv26_1 = extractvalue %dx.types.CBufRet.i32 %1399, 1
  %mv26_2 = extractvalue %dx.types.CBufRet.i32 %1399, 2
  %mv26_3 = extractvalue %dx.types.CBufRet.i32 %1399, 3
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 192, i32 undef, i32 %mv26_0, i32 %mv26_1, i32 %mv26_2, i32 %mv26_3, i8 15, i32 4)
  %mv27_0 = extractvalue %dx.types.CBufRet.i32 %1404, 0
  %mv27_1 = extractvalue %dx.types.CBufRet.i32 %1404, 1
  %mv27_2 = extractvalue %dx.types.CBufRet.i32 %1404, 2
  %mv27_3 = extractvalue %dx.types.CBufRet.i32 %1404, 3
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 208, i32 undef, i32 %mv27_0, i32 %mv27_1, i32 %mv27_2, i32 %mv27_3, i8 15, i32 4)
  %mv28_0 = extractvalue %dx.types.CBufRet.i32 %1409, 0
  %mv28_1 = extractvalue %dx.types.CBufRet.i32 %1409, 1
  %mv28_2 = extractvalue %dx.types.CBufRet.i32 %1409, 2
  %mv28_3 = extractvalue %dx.types.CBufRet.i32 %1409, 3
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 224, i32 undef, i32 %mv28_0, i32 %mv28_1, i32 %mv28_2, i32 %mv28_3, i8 15, i32 4)
  %mv29_0 = extractvalue %dx.types.CBufRet.i32 %1414, 0
  %mv29_1 = extractvalue %dx.types.CBufRet.i32 %1414, 1
  %mv29_2 = extractvalue %dx.types.CBufRet.i32 %1414, 2
  %mv29_3 = extractvalue %dx.types.CBufRet.i32 %1414, 3
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 240, i32 undef, i32 %mv29_0, i32 %mv29_1, i32 %mv29_2, i32 %mv29_3, i8 15, i32 4)
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 104, i32 undef, i32 1297502257, i32 %1376, i32 %1379, i32 undef, i8 7, i32 4)
  br label %mvDone
mvDone:"###;
