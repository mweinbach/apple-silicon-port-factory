; Assemble with DirectX Shader Compiler IDxcAssembler::AssembleToContainer
; and check with IDxcValidator::Validate. Keep matching expressions and
; NaN-sensitive comparisons that HLSL optimization could remove.
target datalayout = "e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64"
target triple = "dxil-ms-dx"

%dx.types.Handle = type { i8* }
%dx.types.ResBind = type { i32, i32, i32, i8 }
%dx.types.ResourceProperties = type { i32, i32 }
%dx.types.ResRet.i32 = type { i32, i32, i32, i32, i32 }
%"class.StructuredBuffer<unsigned int>" = type { i32 }
%"class.RWStructuredBuffer<unsigned int>" = type { i32 }

define void @Compare() {
entry:
  %u = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 0, i32 0, i32 0, i8 1 }, i32 0, i1 false)
  %t = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind zeroinitializer, i32 0, i1 false)
  %src = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %t, %dx.types.ResourceProperties { i32 12, i32 4 })
  %dst = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %u, %dx.types.ResourceProperties { i32 4108, i32 4 })
  %lane = call i32 @dx.op.threadId.i32(i32 93, i32 0)
  %raw = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %src, i32 %lane, i32 0, i8 1, i32 4)
  %a = extractvalue %dx.types.ResRet.i32 %raw, 0
  %x = xor i32 %a, 73
  %y = xor i32 %a, 73
  %f = bitcast i32 %a to float

  %c0 = icmp eq i32 %x, %y
  %bit0 = select i1 %c0, i32 1, i32 0
  %c1 = icmp ne i32 %x, %y
  %bit1 = select i1 %c1, i32 2, i32 0
  %c2 = icmp ugt i32 %x, %y
  %bit2 = select i1 %c2, i32 4, i32 0
  %c3 = icmp uge i32 %x, %y
  %bit3 = select i1 %c3, i32 8, i32 0
  %c4 = icmp ult i32 %x, %y
  %bit4 = select i1 %c4, i32 16, i32 0
  %c5 = icmp ule i32 %x, %y
  %bit5 = select i1 %c5, i32 32, i32 0
  %c6 = icmp sgt i32 %x, %y
  %bit6 = select i1 %c6, i32 64, i32 0
  %c7 = icmp sge i32 %x, %y
  %bit7 = select i1 %c7, i32 128, i32 0
  %c8 = icmp slt i32 %x, %y
  %bit8 = select i1 %c8, i32 256, i32 0
  %c9 = icmp sle i32 %x, %y
  %bit9 = select i1 %c9, i32 512, i32 0
  %c10 = icmp slt i32 %a, %lane
  %bit10 = select i1 %c10, i32 1024, i32 0
  %c11 = fcmp une float %f, %f
  %bit11 = select i1 %c11, i32 2048, i32 0
  %c12 = fcmp oeq float %f, %f
  %bit12 = select i1 %c12, i32 4096, i32 0

  %bits1 = or i32 %bit0, %bit1
  %bits2 = or i32 %bits1, %bit2
  %bits3 = or i32 %bits2, %bit3
  %bits4 = or i32 %bits3, %bit4
  %bits5 = or i32 %bits4, %bit5
  %bits6 = or i32 %bits5, %bit6
  %bits7 = or i32 %bits6, %bit7
  %bits8 = or i32 %bits7, %bit8
  %bits9 = or i32 %bits8, %bit9
  %bits10 = or i32 %bits9, %bit10
  %bits11 = or i32 %bits10, %bit11
  %bits12 = or i32 %bits11, %bit12
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %dst, i32 %lane, i32 0, i32 %bits12, i32 undef, i32 undef, i32 undef, i8 1, i32 4)
  ret void
}

declare i32 @dx.op.threadId.i32(i32, i32) #0

declare void @dx.op.rawBufferStore.i32(i32, %dx.types.Handle, i32, i32, i32, i32, i32, i32, i8, i32) #1

declare %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32, %dx.types.Handle, i32, i32, i8, i32) #2

declare %dx.types.Handle @dx.op.annotateHandle(i32, %dx.types.Handle, %dx.types.ResourceProperties) #0

declare %dx.types.Handle @dx.op.createHandleFromBinding(i32, %dx.types.ResBind, i32, i1) #0

attributes #0 = { nounwind readnone }
attributes #1 = { nounwind }
attributes #2 = { nounwind readonly }

!dx.version = !{!1}
!dx.valver = !{!2}
!dx.shaderModel = !{!3}
!dx.resources = !{!4}
!dx.entryPoints = !{!10}

!1 = !{i32 1, i32 6}
!2 = !{i32 1, i32 7}
!3 = !{!"cs", i32 6, i32 6}
!4 = !{!5, !8, null, null}
!5 = !{!6}
!6 = !{i32 0, %"class.StructuredBuffer<unsigned int>"* undef, !"", i32 0, i32 0, i32 1, i32 12, i32 0, !7}
!7 = !{i32 1, i32 4}
!8 = !{!9}
!9 = !{i32 0, %"class.RWStructuredBuffer<unsigned int>"* undef, !"", i32 0, i32 0, i32 1, i32 12, i1 false, i1 false, i1 false, !7}
!10 = !{void ()* @Compare, !"Compare", null, !4, !11}
!11 = !{i32 0, i64 16, i32 4, !12}
!12 = !{i32 8, i32 1, i32 1}
