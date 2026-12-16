import { cuttingProblem, drawingName, type Plate } from "./drawing";

type XYZ = [number, number, number];
type Vertex = { ref: number; xyz: XYZ; point: number };
const ref = (id: number) => "#" + Math.abs(id);
const refs = (ids: number[]) => "(" + ids.map(ref).join(",") + ")";
const length = (n: number) => n.toFixed(9).replace(/0+$/, "");
const coords = (v: XYZ) => "(" + v.map(length).join(",") + ")";
const east: XYZ = [1, 0, 0];
const up: XYZ = [0, 0, 1];

/** A shared edge belongs to exactly two face bounds. Each bore uses two analytic half cylinders. */
export function solidStep(plate: Plate) {
  const issue = cuttingProblem(plate);
  if (issue) throw Error(issue);
  const records: string[] = [];
  function add(s: string) {
    const id = records.length + 1;
    records.push(ref(id) + " = " + s + ";");
    return id;
  }
  const point = (xyz: XYZ) => add("CARTESIAN_POINT(''," + coords(xyz) + ")");
  const direction = (xyz: XYZ) => add("DIRECTION(''," + coords(xyz) + ")");
  function axis(origin: number, normal: XYZ = up, x: XYZ = east) {
    return add("AXIS2_PLACEMENT_3D(''," + [origin, direction(normal), direction(x)].map(ref).join(",") + ")");
  }
  const vertex = (xyz: XYZ): Vertex => {
    const pt = point(xyz);
    return { xyz, point: pt, ref: add("VERTEX_POINT(''," + ref(pt) + ")") };
  };
  function curve(a: Vertex, b: Vertex, path: number) {
    return add("EDGE_CURVE(''," + [a.ref, b.ref, path].map(ref).join(",") + ",.T.)");
  }
  function line(a: Vertex, b: Vertex) {
    const dir = a.xyz.map((x, i) => Math.sign(b.xyz[i] - x)) as XYZ;
    const vector = add("VECTOR(''," + ref(direction(dir)) + ",1.)");
    return curve(a, b, add("LINE(''," + ref(a.point) + "," + ref(vector) + ")"));
  }
  function bound(edges: number[], inner = false) {
    const links = edges.map(e => add("ORIENTED_EDGE('',*,*," + ref(e) + "," + (e < 0 ? ".F." : ".T.") + ")"));
    const loop = add("EDGE_LOOP(''," + refs(links) + ")");
    return add((inner ? "FACE_BOUND" : "FACE_OUTER_BOUND") + "(''," + ref(loop) + ",.T.)");
  }
  const faces: number[] = [];
  function face(bounds: number[], surface: number, reverse = false) {
    faces.push(add("ADVANCED_FACE(''," + refs(bounds) + "," + ref(surface) + "," + (reverse ? ".F." : ".T.") + ")"));
  }
  const plane = (placement: number) => add("PLANE(''," + ref(placement) + ")");
  const { width, height, thickness } = plate;
  function perimeter(z: number) {
    const vertices = [vertex([0, 0, z]), vertex([width, 0, z]), vertex([width, height, z]), vertex([0, height, z])];
    const edges = vertices.map((v, i) => line(v, vertices[(i + 1) % 4]));
    return { vertices, edges, placement: axis(vertices[0].point) };
  }
  const bottom = perimeter(0), top = perimeter(thickness);
  const sides = bottom.vertices.map((v, i) => line(v, top.vertices[i]));
  const bottomFace = [bound([...bottom.edges].reverse().map(e => -e))];
  const topFace = [bound(top.edges)];
  const tangents: XYZ[] = [east, [0, 1, 0], [-1, 0, 0], [0, -1, 0]];
  tangents.forEach(([x, y], i) => {
    const side = axis(bottom.vertices[i].point, [y, -x, 0], [x, y, 0]);
    face([bound([bottom.edges[i], sides[(i + 1) % 4], -top.edges[i], -sides[i]])], plane(side));
  });

  for (const { x, y, diameter } of plate.holes) {
    const r = diameter / 2;
    const rim = (z: number) => {
      const right = vertex([x + r, y, z]), left = vertex([x - r, y, z]);
      const placement = axis(point([x, y, z]));
      const circle = add("CIRCLE(''," + ref(placement) + "," + length(r) + ")");
      return { placement, right, left, a: curve(right, left, circle), b: curve(left, right, circle) };
    };
    const low = rim(0), high = rim(thickness);
    bottomFace.push(bound([low.a, low.b], true));
    topFace.push(bound([-high.b, -high.a], true));
    const rEdge = line(low.right, high.right), lEdge = line(low.left, high.left);
    const cylinder = add("CYLINDRICAL_SURFACE(''," + ref(low.placement) + "," + length(r) + ")");
    face([bound([-low.a, rEdge, high.a, -lEdge])], cylinder, true);
    face([bound([-low.b, lEdge, high.b, -rEdge])], cylinder, true);
  }
  face(bottomFace, plane(bottom.placement), true);
  face(topFace, plane(top.placement));
  const name = drawingName(plate);
  const shell = add("CLOSED_SHELL(''," + refs(faces) + ")");
  const solid = add("MANIFOLD_SOLID_BREP('" + name + "'," + ref(shell) + ")");
  const lengthUnit = add("(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.))");
  const angleUnit = add("(NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.))");
  const solidAngle = add("(NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT())");
  const accuracy = add("UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-7)," + ref(lengthUnit) + ",'distance_accuracy_value','')");
  const context = add("(GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((" +
    ref(accuracy) + ")) GLOBAL_UNIT_ASSIGNED_CONTEXT(" + refs([lengthUnit, angleUnit, solidAngle]) +
    ") REPRESENTATION_CONTEXT('Model','3D'))");
  const shape = add("ADVANCED_BREP_SHAPE_REPRESENTATION(''," + refs([bottom.placement, solid]) + "," + ref(context) + ")");
  const app = add("APPLICATION_CONTEXT('automotive design')");
  add("APPLICATION_PROTOCOL_DEFINITION('international standard','automotive_design',2000," + ref(app) + ")");
  const productContext = add("PRODUCT_CONTEXT(''," + ref(app) + ",'mechanical')");
  const product = add("PRODUCT('" + name + "','" + name + "','',(" + ref(productContext) + "))");
  const formation = add("PRODUCT_DEFINITION_FORMATION('',''," + ref(product) + ")");
  const definitionContext = add("PRODUCT_DEFINITION_CONTEXT('part definition'," + ref(app) + ",'design')");
  const definition = add("PRODUCT_DEFINITION('design',''," + ref(formation) + "," + ref(definitionContext) + ")");
  const productShape = add("PRODUCT_DEFINITION_SHAPE('',''," + ref(definition) + ")");
  add("SHAPE_DEFINITION_REPRESENTATION(" + ref(productShape) + "," + ref(shape) + ")");
  return ["ISO-10303-21;", "HEADER;", "FILE_DESCRIPTION(('Mounting plate in mm'),'2;1');",
    "FILE_NAME('" + name + ".step','" + new Date().toISOString() + "',(''),(''),'Bomcad','Bomcad','');",
    "FILE_SCHEMA(('AUTOMOTIVE_DESIGN'));", "ENDSEC;", "DATA;", ...records, "ENDSEC;", "END-ISO-10303-21;", ""].join("\n");
}
