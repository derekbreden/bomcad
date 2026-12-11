// `node --test step/tests/` on Node 21+ runs this directory's index file; Node 18 and 20
// collect *.test.mjs from the directory themselves and skip this file.
import './import.test.mjs';
