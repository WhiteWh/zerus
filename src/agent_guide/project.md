Where a project's agents run (hgs guide project)

A project's setup lives on the computer that holds its folder: which
computers run its agents, how each reaches the project, and New session's
defaults. You may read and change it while the project allows AI access
(the default); the person turns that off and on in the project's panel.

  hgs project setup [PROJECT] [--json]
      Read the setup: routing, AI access, pairing over SSH, paired computers.
  hgs project route PROJECT COMPUTER on|off|tools|folder [--workspace PATH]
      Change where agents run, at once. tools: COMPUTER works on this
      computer's folder through Project tools, in its working folder PATH.
  hgs project setup connect PROJECT COMPUTER [--workspace PATH] [--json]
      One step for Project tools: the project's profile for its folder here,
      COMPUTER in tools mode with PATH (also added as its project folder) and
      the pairing. Exit 0: connected. Exit 3: the person still enters the
      printed code in the project's panel on COMPUTER; run it again after.
  hgs project setup set --json
      JSON stdin: project and any of pool {COMPUTER: {enabled, mode,
      workspace}}, agent, account, model, autoGrant, ai_access, ssh_pairing.

Rules
- Run these on the computer that holds the project's folder (hgs @h ...).
- You may turn ai_access or ssh_pairing off, never on: ask the person.
- With autoGrant on (the default), a session on a tools computer gets
  Project tools access at its first call; nothing to grant by hand.
- PATH must exist on COMPUTER: hgs @COMPUTER dirs --create PATH.
- MCP servers, jobs and applications: hgs project-tool profile show|put.
