# App Store listing drafts

Text to paste into App Store Connect. Limits are Apple's (App Store Connect Help, "App
information" and "Platform version information"); counts are characters, measured.

## App name (2 to 30)

| Option | Count |
| --- | --- |
| Bomcad | 6 |
| Bomcad: Parts for Agents | 24 |
| Bomcad Hardware Desk | 20 |

The name must be free in the store; only App Store Connect can say whether it is.

## Subtitle (up to 30)

| Option | Count |
| --- | --- |
| See what your agent built | 25 |
| Look, print and check parts | 27 |
| Your seat in a hardware build | 29 |

## Promotional text (up to 170)

Your coding agent writes the CAD and slices the prints. Open the link it hands you to see that
part in 3D, play its print layer by layer, or check how two parts fit.

## Description (up to 4000, plain text)

Bomcad is your seat in a hardware project that coding agents work on.

Agents such as Claude Code and Codex write CAD as code, export the models and slice the prints. You keep Bomcad open. The agent hands you a link, and the link opens a tab on exactly that view of your project's files. Open it when you choose, as often as you like: it shows the files as they are then.

LOOK
• Inspect a part or a whole assembly in live 3D, in light or dark mode.
• Select a part, a face or an edge. Cut a section with the cut faces capped. X-ray, edges and rulers in millimetres. Find any solid by name.
• Copy Pick gives you a line of text that names exactly the geometry you pointed at. Paste it to your agent.
• When the agent changes a file, the model updates where it stands.

MAKE
• Play a sliced print layer by layer, coloured by type, height, speed or filament, with its layers, time and filament.
• Print hands the sliced file to the printer app or slicer on your Mac.
• Reads sliced files from Bambu Studio, OrcaSlicer, PrusaSlicer and Cura.

CHECK
• Fit shows two parts where they meet, with the clearance painted on the surfaces that meet, seated or drawn apart, and one verdict: Fits, Too tight, Too loose, Cuts in, or Could not measure.
• Checks measure your project's rules, fits and prints in the background, and show what they measured and the geometry that shows it.

A PROJECT IS A FOLDER
Open any folder. Bomcad lists its models (STEP, 3MF, glTF and GLB, STL, OBJ), sliced prints, PDFs and recorded changes with no setup. A small bomcad.toml and a parts catalog say more. Try the built-in sample first.

FOR YOUR AGENT
Turn on Let agents connect in Settings, and paste the line it shows into your agent app. The connection listens only on your Mac, only while switched on, and only answers requests that carry its token. The agent can measure gaps and overlaps, try a move, cut a section, read your picks, run the checks and hand you links. No tool changes a file.

PRIVATE BY DESIGN
Bomcad collects nothing and sends nothing. There is no account and no analytics. It reads only the folders you open.

Bomcad is open source under the MIT licence.

## Keywords (up to 100 bytes, comma-separated, no spaces needed)

cad,step,stl,3mf,gltf,gcode,3d printing,slicer,assembly,clearance,mcp,agent,section,viewer,bom

(94 bytes. Apple asks not to repeat the app name or use other companies' names, so no slicer or
agent-app brands are listed here.)

## What's new (first version)

The first release of Bomcad: 3D, Print and Fit views, checks, links and picks, and the agent
connection.

## URLs

- Support URL: https://bomcad.com/support/ (Apple asks that it lead to real contact
  information; it points to the GitHub issues page)
- Marketing URL: https://bomcad.com/
- Privacy Policy URL: https://bomcad.com/privacy/

## Category

Developer Tools (the app's `LSApplicationCategoryType` in `app/project.yml` is
`public.app-category.developer-tools`; App Store Connect's primary category should match).
