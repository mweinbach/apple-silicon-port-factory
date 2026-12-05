; Assemble with DXC IDxcAssembler::AssembleToContainer and IDxcValidator::Validate.
; Keep two identical register calculations and a third, independent selector
; over the same table. HLSL optimization can share the first two too early.
target datalayout = "e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64"
target triple = "dxil-ms-dx"

%dx.types.Handle = type { i8* }
%dx.types.ResBind = type { i32, i32, i32, i8 }
%dx.types.ResourceProperties = type { i32, i32 }
%dx.types.ResRet.i32 = type { i32, i32, i32, i32, i32 }
%struct.ByteAddressBuffer = type { i32 }
%struct.RWByteAddressBuffer = type { i32 }

define void @RepeatedSelector() {
  %1 = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 0, i32 0, i32 0, i8 1 }, i32 0, i1 false)
  %2 = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 2, i32 2, i32 0, i8 0 }, i32 2, i1 false)
  %3 = call i32 @dx.op.threadId.i32(i32 93, i32 0)
  %4 = shl i32 %3, 4
  %5 = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %2, %dx.types.ResourceProperties { i32 11, i32 0 })
  %6 = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %5, i32 %4, i32 undef, i8 15, i32 4)
  %7 = extractvalue %dx.types.ResRet.i32 %6, 0
  %8 = extractvalue %dx.types.ResRet.i32 %6, 1
  %9 = extractvalue %dx.types.ResRet.i32 %6, 2
  %10 = extractvalue %dx.types.ResRet.i32 %6, 3
  %11 = icmp eq i32 %9, 0
  br i1 %11, label %done, label %copy

copy:
  %first = add i32 %7, 7
  %again = add i32 %7, 7
  %other = add i32 %8, 7
  %first.h = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 7, i32 -1, i32 3, i8 0 }, i32 %first, i1 true)
  %first.raw = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %first.h, %dx.types.ResourceProperties { i32 11, i32 0 })
  %first.pair = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %first.raw, i32 %10, i32 undef, i8 3, i32 4)
  %again.h = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 7, i32 -1, i32 3, i8 0 }, i32 %again, i1 true)
  %again.raw = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %again.h, %dx.types.ResourceProperties { i32 11, i32 0 })
  %again.pair = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %again.raw, i32 %10, i32 undef, i8 3, i32 4)
  %other.h = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 7, i32 -1, i32 3, i8 0 }, i32 %other, i1 true)
  %other.raw = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %other.h, %dx.types.ResourceProperties { i32 11, i32 0 })
  %other.pair = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %other.raw, i32 %10, i32 undef, i8 3, i32 4)
  %x = extractvalue %dx.types.ResRet.i32 %first.pair, 0
  %y = extractvalue %dx.types.ResRet.i32 %again.pair, 1
  %z = extractvalue %dx.types.ResRet.i32 %other.pair, 0
  %w = extractvalue %dx.types.ResRet.i32 %other.pair, 1
  %dst = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %1, %dx.types.ResourceProperties { i32 4107, i32 0 })
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %dst, i32 %4, i32 undef, i32 %x, i32 %y, i32 %z, i32 %w, i8 15, i32 4)
  br label %done

done:
  ret void
}

declare i32 @dx.op.threadId.i32(i32, i32) #0

declare %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32, %dx.types.Handle, i32, i32, i8, i32) #1

declare void @dx.op.rawBufferStore.i32(i32, %dx.types.Handle, i32, i32, i32, i32, i32, i32, i8, i32) #2

declare %dx.types.Handle @dx.op.annotateHandle(i32, %dx.types.Handle, %dx.types.ResourceProperties) #0

declare %dx.types.Handle @dx.op.createHandleFromBinding(i32, %dx.types.ResBind, i32, i1) #0

attributes #0 = { nounwind readnone }
attributes #1 = { nounwind readonly }
attributes #2 = { nounwind }

!dx.version = !{!1}
!dx.valver = !{!2}
!dx.shaderModel = !{!3}
!dx.resources = !{!4}
!dx.entryPoints = !{!10}

!1 = !{i32 1, i32 6}
!2 = !{i32 1, i32 7}
!3 = !{!"cs", i32 6, i32 6}
!4 = !{!5, !8, null, null}
!5 = !{!6, !7}
!6 = !{i32 0, %struct.ByteAddressBuffer* undef, !"", i32 0, i32 2, i32 1, i32 11, i32 0, null}
!7 = !{i32 1, [0 x %struct.ByteAddressBuffer]* undef, !"", i32 3, i32 7, i32 -1, i32 11, i32 0, null}
!8 = !{!9}
!9 = !{i32 0, %struct.RWByteAddressBuffer* undef, !"", i32 0, i32 0, i32 1, i32 11, i1 false, i1 false, i1 false, null}
!10 = !{void ()* @RepeatedSelector, !"RepeatedSelector", null, !4, !11}
!11 = !{i32 0, i64 16, i32 4, !12}
!12 = !{i32 8, i32 1, i32 1}
