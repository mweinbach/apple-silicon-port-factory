; Assemble with DirectX Shader Compiler IDxcAssembler::AssembleToContainer
; and check with IDxcValidator::Validate. The explicit back edges and sibling
; copies here are intentional. An HLSL optimizer may choose different values
; or remove the missing edges before this test reaches the importer.
; Two observable loop exits require the general block selector.
target datalayout = "e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64"
target triple = "dxil-ms-dx"

%dx.types.Handle = type { i8* }
%dx.types.ResBind = type { i32, i32, i32, i8 }
%dx.types.ResourceProperties = type { i32, i32 }
%dx.types.ResRet.i32 = type { i32, i32, i32, i32, i32 }
%"class.StructuredBuffer<unsigned int>" = type { i32 }
%"class.RWStructuredBuffer<unsigned int>" = type { i32 }

define void @Edges() {
entry:
  %table = alloca [2 x i32], align 4
  %a = getelementptr [2 x i32], [2 x i32]* %table, i32 0, i32 0
  %b = getelementptr [2 x i32], [2 x i32]* %table, i32 0, i32 1
  store i32 1090519040, i32* %a, align 4
  store i32 1644167168, i32* %b, align 4
  %u = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 0, i32 0, i32 0, i8 1 }, i32 0, i1 false)
  %t = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind zeroinitializer, i32 0, i1 false)
  %src = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %t, %dx.types.ResourceProperties { i32 12, i32 4 })
  %dst = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %u, %dx.types.ResourceProperties { i32 4108, i32 4 })
  %lane = call i32 @dx.op.threadId.i32(i32 93, i32 0)
  %raw = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %src, i32 %lane, i32 0, i8 1, i32 4)
  %mask = extractvalue %dx.types.ResRet.i32 %raw, 0
  br label %loop

loop:
  %i = phi i32 [ 0, %entry ], [ %next, %keep ], [ %next, %miss ]
  %x = phi i32 [ 17, %entry ], [ %new, %keep ], [ undef, %miss ]
  %previous = phi i32 [ 204, %entry ], [ %x, %keep ], [ %x, %miss ]
  %wide = phi i64 [ 219043332096, %entry ], [ 717259538432, %keep ], [ undef, %miss ]
  %flag = phi i1 [ true, %entry ], [ true, %keep ], [ undef, %miss ]
  %index = and i32 %x, 1
  %ptr = getelementptr [2 x i32], [2 x i32]* %table, i32 0, i32 %index
  %color = load i32, i32* %ptr, align 4
  %p = shl i32 %previous, 8
  %upper = lshr i64 %wide, 32
  %w = trunc i64 %upper to i32
  %q = shl i32 %w, 16
  %r = or i32 %p, %x
  %s = or i32 %q, %r
  %value = or i32 %s, %color
  %base = mul i32 %lane, 8
  %off = shl i32 %i, 1
  %even = add i32 %base, %off
  br i1 %flag, label %yes, label %no

yes:
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %dst, i32 %even, i32 0, i32 %value, i32 undef, i32 undef, i32 undef, i8 1, i32 4)
  %last = icmp eq i32 %i, 3
  %mode = and i32 %mask, 8
  %extra = icmp ne i32 %mode, 0
  %other = and i1 %last, %extra
  br i1 %other, label %note, label %latch

no:
  %odd = add i32 %even, 1
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %dst, i32 %odd, i32 0, i32 %value, i32 undef, i32 undef, i32 undef, i8 1, i32 4)
  br label %latch

latch:
  %next = add i32 %i, 1
  %done = icmp eq i32 %next, 4
  br i1 %done, label %exit, label %choose

choose:
  %bit = and i32 %i, 3
  %bits = lshr i32 %mask, %bit
  %valid = trunc i32 %bits to i1
  br i1 %valid, label %keep, label %miss

keep:
  %new = add i32 %i, 32
  br label %loop

miss:
  br label %loop

note:
  %tail = add i32 %lane, 64
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %dst, i32 %tail, i32 0, i32 123, i32 undef, i32 undef, i32 undef, i8 1, i32 4)
  br label %exit

exit:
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
!10 = !{void ()* @Edges, !"Edges", null, !4, !11}
!11 = !{i32 0, i64 1048592, i32 4, !12}
!12 = !{i32 8, i32 1, i32 1}
