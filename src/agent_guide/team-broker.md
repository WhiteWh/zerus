Build broker: members sharing one folder (hgs guide team-broker)

When two or more members work in one folder (a game project, no worktrees),
their builds would race in one build folder and compile each other's
half-written files. The owner's build broker stops that. It is off by default.

Lead: your inbox names a shared folder; propose the switch on a card:
{"kind":"switch-setting","setting":"build_broker","value":true}.

Member, with the broker on: a build template runs in your own snapshot of the
folder. Name the files you change: "args":{"files":["src/a.cpp"]}; the rest
builds at HEAD, so another member's unfinished file never reaches your build.
Builds of one build folder run one at a time; an unchanged tree builds once.
A failure in another member's file may be theirs or a dependency of yours:
check what your change touches, else wait and build again; never edit theirs.

Shared mode (an Unreal project, or mode = "shared" in [build_broker]):
builds run in the folder itself, one at a time, with no copy. Each build
waits (ready_wait_s, 300 by default) until the others have asked for a
build since they last changed their files. So ask for a build when your
edits compile, never mid-edit, and name your files as above.

Unreal: ue-build, ue-cook and ue-stage all queue through the broker.
ue-cook {"project":"Game.uproject","platform":"TargetA"} cooks one
platform; "cookdirs":["Content/Part1"] cooks one part only. ue-stage
stages and paks what was cooked. People without Zerus fetch published
results with hgs-executor broker-pull (artifact executor README).
