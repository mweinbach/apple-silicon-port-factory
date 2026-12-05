# Emit exactly the observed successful library requests. With --slurpfile
# package programs.json, compare the complete package inventory to the audit
# and map every entry occurrence to its ordered slots. Use vulkan-program
# verify independently for the canonical index, library bytes and device.

def ordinary_kind:
  if . == 0 then "vertex"
  elif . == 4 then "fragment"
  elif . == 5 then "kernel"
  else error("unknown ordinary model")
  end;

def libraries:
  (.programs[]
   | select(.metallib.status == "passed")
   | {request: .group, functions: .msl.evidence.functions,
      interface: .msl.evidence.interface, msl_sha256: .msl.evidence.sha256,
      metallib_sha256: .metallib.evidence.sha256}),
  (.modules[] as $m
   | $m.entries | to_entries[] | .key as $i | .value
   | select(.metallib.status == "passed")
   | {request: {label: "ordinary/\($m.sha256)/\($i)",
                stages: [{sha256: $m.sha256, model: .execution_model,
                          entry: .name, specialization: []}]},
      functions: [{name: .msl.evidence.metal_entry, kind: (.execution_model | ordinary_kind)}],
      interface: {schema: "vulkan-stage/v1", reflection: .msl.evidence.reflection},
      msl_sha256: .msl.evidence.sha256, metallib_sha256: .metallib.evidence.sha256});

def slots($programs):
  $programs[] as $p
  | $p.request.stages | to_entries[] | .key as $i | .value
  | {id: ([.sha256, .model, .entry] | tojson),
     slot: {label: $p.request.label, stage_index: $i, specialization,
            metallib_sha256: $p.metallib_sha256}};

def mapping($programs):
  (reduce slots($programs) as $s ({}; .[$s.id] += [$s.slot])) as $by_entry
  | [.modules[] | .sha256 as $digest
     | {sha256, paths, original: .original.status,
        entries: [.entries[] | {execution_model, name,
          programs: ($by_entry[[$digest, .execution_model, .name] | tojson] // [])}]}];

if .schema_version != 1 or (.summary.inventory_complete != true) or .setup_errors != [] then
  error("expected a v1 audit with a complete file inventory and working tools")
elif .validator.flags != [] and .validator.flags != ["--scalar-block-layout"] then
  error("this validation profile cannot be reproduced by vulkan-program")
else . end
| [libraries] as $programs
| if ($programs | length) == 0 then error("no successful libraries to package")
  elif ($programs | unique_by(.request.label) | length) != ($programs | length) then
    error("ambiguous package labels, use unique names in the program lists")
  elif ($ARGS.named | has("package")) then
    {schema: "port-vulkan-programs/v1", compiler: .compiler.build, target: .compiler.target,
     toolchain: .compiler.metal_toolchain,
     validation: {target_env: .validator.target_env, scalar_block_layout: (.validator.flags != [])},
     programs: INDEX($programs[]; .request.label)} as $expected
    | if ($ARGS.named.package | length) != 1 or $ARGS.named.package[0].inventory != $expected
      then error("package inventory differs from the audited library set")
      else mapping($programs)
      end
  else [$programs[].request]
  end
