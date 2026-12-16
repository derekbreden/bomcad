# Ranch Water Monitor

Open this folder in Bomcad to inspect Sunpulse’s fictional SP-UNIT-01. Its parts list links
each solid to the same item codes used by the installed sample and browser trial.

The released example has one sealed core centered on an aluminum clamp. The housing, gasket
and lid enclose a 92 × 60 × 3.5 mm board. The case measures 110 × 76 × 42 mm including its
solar window. The glands project beyond the case. The clamp measures 48 × 96 × 14 mm.

In the sample company, choose **Preview change** and increase the sealed core quantity to two.
Choose **Check clearance** to place two complete cores over the outer rows of clamp holes,
80 mm apart. The measurement is the shortest distance between the two housing walls.
At 76 mm they touch. Below that spacing, Bomcad can measure the volume they share.
**Save layout** downloads the proposed assembly as a separate model.

These dimensions describe an example assembly. The hole pattern, board components and fittings
are illustrative. The model omits fastening details, potting, cable routing and the tank rim.
Wall clearance alone cannot establish that the assembly will mount, seal or carry a load.

Regenerate the model and parts list from the repository root with
`python3 -B examples/ranch-monitor/monitor.py`. The script uses Python’s standard library and
the mesh primitives in the neighboring pump-mount example.
