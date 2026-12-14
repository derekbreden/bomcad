// The conversion both hosts share: STEP, IGES or BREP bytes in, bomcad flat scene file
// (version 3) bytes out, through an occt-import-js instance the host has started.
//
// Plain JavaScript with no host APIs, so it runs as a CommonJS module under Node (import.mjs)
// and as a classic script under JavaScriptCore (jsc.js), where it defines `bomcadStep`.

(function (root, define) {
  const api = define();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.bomcadStep = api;
})(typeof globalThis === 'object' ? globalThis : this, function () {
  'use strict';

  const SCENE_VERSION = 3;
  const DEFAULT_LINEAR_MM = 0.01;
  const DEFAULT_ANGULAR_DEG = 5;
  const FORMATS = { '.step': 'step', '.stp': 'step', '.iges': 'iges', '.igs': 'iges', '.brep': 'brep' };

  class ImportError extends Error {}

  function fail(message) {
    throw new ImportError(message);
  }

  /** The format a file name's extension names, or null. */
  function formatOf(name) {
    const dot = name.lastIndexOf('.');
    return dot < 0 ? null : FORMATS[name.slice(dot).toLowerCase()] ?? null;
  }

  /** Mesh index → the name of the assembly node that holds it. */
  function meshNames(result) {
    const names = new Map();
    const walk = (node) => {
      for (const index of node.meshes ?? []) {
        if (!names.has(index)) names.set(index, node.name ?? '');
      }
      for (const child of node.children ?? []) walk(child);
    };
    if (result.root) walk(result.root);
    return names;
  }

  function uniqueNames(raw) {
    const taken = new Set();
    return raw.map((name) => {
      let candidate = name;
      for (let n = 2; taken.has(candidate); n++) candidate = `${name}/${n}`;
      taken.add(candidate);
      return candidate;
    });
  }

  function checkMesh(file, label, mesh) {
    const pos = mesh.attributes?.position?.array;
    const nrm = mesh.attributes?.normal?.array;
    const idx = mesh.index?.array;
    const faces = mesh.brep_faces;
    const where = `${file}: ${label}`;
    if (!pos || !idx || pos.length === 0 || idx.length === 0) fail(`${where}: shape has no triangles`);
    if (pos.length % 3 !== 0 || idx.length % 3 !== 0) fail(`${where}: vertex or index array is not whole triples`);
    if (!nrm || nrm.length !== pos.length) fail(`${where}: the importer gave no normal for every vertex`);
    for (let i = 0; i < pos.length; i++) {
      if (!Number.isFinite(pos[i]) || !Number.isFinite(Math.fround(pos[i]))) {
        fail(`${where}: non-finite coordinate at vertex ${Math.floor(i / 3)}`);
      }
      if (!Number.isFinite(nrm[i])) fail(`${where}: non-finite normal at vertex ${Math.floor(i / 3)}`);
    }
    const vertexCount = pos.length / 3;
    for (let i = 0; i < idx.length; i++) {
      const v = idx[i];
      if (!Number.isInteger(v) || v < 0 || v >= vertexCount) {
        fail(`${where}: triangle ${Math.floor(i / 3)} names vertex ${v}, outside 0..${vertexCount - 1}`);
      }
    }
    const triangles = idx.length / 3;
    if (!Array.isArray(faces) || faces.length === 0) fail(`${where}: the importer gave no B-rep face list`);
    let next = 0;
    faces.forEach((face, k) => {
      const { first, last } = face;
      if (!Number.isInteger(first) || !Number.isInteger(last)) fail(`${where}: B-rep face ${k} has no triangle range`);
      if (last < first) fail(`${where}: B-rep face ${k} has no triangles (the mesher could not triangulate it)`);
      if (first !== next) {
        fail(`${where}: B-rep face ${k} starts at triangle ${first}, expected ${next}; the face list does not cover the triangles`);
      }
      next = last + 1;
    });
    if (next !== triangles) {
      fail(`${where}: the face list covers triangles 0..${next - 1} of 0..${triangles - 1}`);
    }
    return { pos, nrm, idx, faces };
  }

  function meshColor(mesh) {
    // OpenCascade reads STEP/IGES colours as sRGB and hands back linear RGB, which is what the
    // scene file stores, so the values pass through unchanged.
    const valid = (c) => Array.isArray(c) && c.length === 3 && c.every(Number.isFinite);
    if (valid(mesh.color)) return mesh.color;
    const faceColors = (mesh.brep_faces ?? []).map((f) => f.color);
    if (faceColors.length > 0 && faceColors.every(valid)
        && faceColors.every((c) => c.every((x, i) => x === faceColors[0][i]))) {
      return faceColors[0];
    }
    return null;
  }

  /** UTF-8 bytes of a string, without TextEncoder, which JavaScriptCore does not have. */
  function utf8(text) {
    const out = [];
    for (const char of text) {
      let c = char.codePointAt(0);
      if (c >= 0xd800 && c <= 0xdfff) c = 0xfffd;
      if (c < 0x80) out.push(c);
      else if (c < 0x800) out.push(0xc0 | (c >> 6), 0x80 | (c & 63));
      else if (c < 0x10000) out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      else out.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
    }
    return Uint8Array.from(out);
  }

  const MM_PER_INCH = 25.4;
  const MM2_PER_IN2 = MM_PER_INCH * MM_PER_INCH;
  const MM3_PER_IN3 = MM_PER_INCH * MM_PER_INCH * MM_PER_INCH;

  /** Decodes ASCII bytes into a JS string without TextDecoder (works under JavaScriptCore too). */
  function asciiText(bytes) {
    const chunks = [];
    const step = 16384;
    for (let i = 0; i < bytes.length; i += step) {
      const end = Math.min(i + step, bytes.length);
      const slice = bytes.subarray(i, end);
      let s = '';
      for (let j = 0; j < slice.length; j++) {
        const b = slice[j];
        s += b < 128 ? String.fromCharCode(b) : ' ';
      }
      chunks.push(s);
    }
    return chunks.join('');
  }

  /** Detects the source file's declared length units and raw STEP surface entity counts. */
  function detectStepUnits(bytes, format = 'step') {
    if (format === 'brep') {
      return { source_units: 'mm', units_scale_to_mm: 1.0, step_entity_counts: null };
    }
    const text = asciiText(bytes);
    if (format === 'iges') {
      // IGES Global section: look for common unit names in Hollerith strings
      const upper = text.slice(0, Math.min(text.length, 65536)).toUpperCase();
      if (/\d+H(IN|INCH|INCHES)\b/.test(upper)) {
        return { source_units: 'in', units_scale_to_mm: 25.4, step_entity_counts: null };
      }
      if (/\d+H(FT|FOOT|FEET)\b/.test(upper)) {
        return { source_units: 'ft', units_scale_to_mm: 304.8, step_entity_counts: null };
      }
      if (/\d+HCM\b/.test(upper)) {
        return { source_units: 'cm', units_scale_to_mm: 10.0, step_entity_counts: null };
      }
      if (/\d+HM\b/.test(upper)) {
        return { source_units: 'm', units_scale_to_mm: 1000.0, step_entity_counts: null };
      }
      return { source_units: 'mm', units_scale_to_mm: 1.0, step_entity_counts: null };
    }
    const upper = text.toUpperCase();
    // Check CONVERSION_BASED_UNIT before SI_UNIT, because inch/foot STEP files also declare SI mm.
    let source_units = 'mm';
    let units_scale_to_mm = 1.0;
    if (/CONVERSION_BASED_UNIT\s*\(\s*'(INCH|INCHES|IN)'/.test(upper)) {
      source_units = 'in';
      units_scale_to_mm = 25.4;
    } else if (/CONVERSION_BASED_UNIT\s*\(\s*'(FOOT|FEET|FT)'/.test(upper)) {
      source_units = 'ft';
      units_scale_to_mm = 304.8;
    } else if (/SI_UNIT\s*\(\s*\.MILLI\.\s*,\s*\.METRE\.\s*\)/.test(upper)) {
      source_units = 'mm';
      units_scale_to_mm = 1.0;
    } else if (/SI_UNIT\s*\(\s*\.CENTI\.\s*,\s*\.METRE\.\s*\)/.test(upper)) {
      source_units = 'cm';
      units_scale_to_mm = 10.0;
    } else if (/SI_UNIT\s*\(\s*\$\s*,\s*\.METRE\.\s*\)/.test(upper)) {
      source_units = 'm';
      units_scale_to_mm = 1000.0;
    }
    const countMatches = (re) => {
      const m = upper.match(re);
      return m ? m.length : 0;
    };
    const step_entity_counts = {
      planes: countMatches(/\bPLANE\s*\(/g),
      cylinders: countMatches(/\bCYLINDRICAL_SURFACE\s*\(/g),
      cones: countMatches(/\bCONICAL_SURFACE\s*\(/g),
      spheres: countMatches(/\bSPHERICAL_SURFACE\s*\(/g),
      tori: countMatches(/\bTOROIDAL_SURFACE\s*\(/g),
      bsplines: countMatches(/\bB_SPLINE_SURFACE/g),
    };
    return { source_units, units_scale_to_mm, step_entity_counts };
  }

  /** Smallest eigenvector of a 3x3 symmetric matrix via Jacobi rotations. */
  function smallestEigenvector3(m00, m01, m02, m11, m12, m22) {
    const a = [
      [m00, m01, m02],
      [m01, m11, m12],
      [m02, m12, m22],
    ];
    const v = [
      [1, 0, 0],
      [0, 1, 0],
      [0, 0, 1],
    ];
    for (let iter = 0; iter < 24; iter++) {
      let p = 0;
      let q = 1;
      let maxOff = Math.abs(a[0][1]);
      if (Math.abs(a[0][2]) > maxOff) { p = 0; q = 2; maxOff = Math.abs(a[0][2]); }
      if (Math.abs(a[1][2]) > maxOff) { p = 1; q = 2; maxOff = Math.abs(a[1][2]); }
      if (maxOff < 1e-12) break;
      const app = a[p][p];
      const aqq = a[q][q];
      const apq = a[p][q];
      const tau = (aqq - app) / (2 * apq);
      const t = tau >= 0 ? 1 / (tau + Math.sqrt(1 + tau * tau)) : -1 / (-tau + Math.sqrt(1 + tau * tau));
      const c = 1 / Math.sqrt(1 + t * t);
      const s = t * c;
      for (let k = 0; k < 3; k++) {
        if (k !== p && k !== q) {
          const akp = a[k][p];
          const akq = a[k][q];
          a[k][p] = a[p][k] = c * akp - s * akq;
          a[k][q] = a[q][k] = s * akp + c * akq;
        }
      }
      a[p][p] = c * c * app - 2 * s * c * apq + s * s * aqq;
      a[q][q] = s * s * app + 2 * s * c * apq + c * c * aqq;
      a[p][q] = a[q][p] = 0;
      for (let k = 0; k < 3; k++) {
        const vkp = v[k][p];
        const vkq = v[k][q];
        v[k][p] = c * vkp - s * vkq;
        v[k][q] = s * vkp + c * vkq;
      }
    }
    let minIdx = 0;
    if (a[1][1] < a[minIdx][minIdx]) minIdx = 1;
    if (a[2][2] < a[minIdx][minIdx]) minIdx = 2;
    const vec = [v[0][minIdx], v[1][minIdx], v[2][minIdx]];
    const len = Math.hypot(vec[0], vec[1], vec[2]) || 1;
    return [vec[0] / len, vec[1] / len, vec[2] / len];
  }

  /** Kasa 2D algebraic circle fit over points [[x, y], ...]. Returns { cx, cy, r, maxErr } or null. */
  function fitCircle2D(pts) {
    if (pts.length < 3) return null;
    let mx = 0;
    let my = 0;
    for (let i = 0; i < pts.length; i++) {
      mx += pts[i][0];
      my += pts[i][1];
    }
    mx /= pts.length;
    my /= pts.length;
    let suu = 0;
    let suv = 0;
    let svv = 0;
    let suuu = 0;
    let svvv = 0;
    let suvv = 0;
    let svuu = 0;
    for (let i = 0; i < pts.length; i++) {
      const u = pts[i][0] - mx;
      const v = pts[i][1] - my;
      const u2 = u * u;
      const v2 = v * v;
      suu += u2;
      suv += u * v;
      svv += v2;
      suuu += u2 * u;
      svvv += v2 * v;
      suvv += u * v2;
      svuu += v * u2;
    }
    const det = suu * svv - suv * suv;
    if (Math.abs(det) < 1e-12) return null;
    const rhs1 = 0.5 * (suuu + suvv);
    const rhs2 = 0.5 * (svvv + svuu);
    const uc = (rhs1 * svv - rhs2 * suv) / det;
    const vc = (suu * rhs2 - suv * rhs1) / det;
    const cx = mx + uc;
    const cy = my + vc;
    let rSum = 0;
    for (let i = 0; i < pts.length; i++) {
      rSum += Math.hypot(pts[i][0] - cx, pts[i][1] - cy);
    }
    const r = rSum / pts.length;
    if (!Number.isFinite(r) || r <= 1e-4) return null;
    let maxErr = 0;
    for (let i = 0; i < pts.length; i++) {
      const err = Math.abs(Math.hypot(pts[i][0] - cx, pts[i][1] - cy) - r);
      if (err > maxErr) maxErr = err;
    }
    return { cx, cy, r, maxErr };
  }

  function orthonormalBasis(axis) {
    const ref = Math.abs(axis[2]) < 0.9 ? [0, 0, 1] : [1, 0, 0];
    const ux = axis[1] * ref[2] - axis[2] * ref[1];
    const uy = axis[2] * ref[0] - axis[0] * ref[2];
    const uz = axis[0] * ref[1] - axis[1] * ref[0];
    const ul = Math.hypot(ux, uy, uz) || 1;
    const u = [ux / ul, uy / ul, uz / ul];
    const v = [
      axis[1] * u[2] - axis[2] * u[1],
      axis[2] * u[0] - axis[0] * u[2],
      axis[0] * u[1] - axis[1] * u[0],
    ];
    return { u, v };
  }

  /** Computes exact volume, surface area, bounds, and planar/cylindrical face counts for one solid. */
  function analyzeSolidBrep(mesh) {
    const { pos, idx, faces } = mesh;
    const min = [Infinity, Infinity, Infinity];
    const max = [-Infinity, -Infinity, -Infinity];
    for (let i = 0; i < pos.length; i += 3) {
      for (let k = 0; k < 3; k++) {
        const v = pos[i + k];
        if (v < min[k]) min[k] = v;
        if (v > max[k]) max[k] = v;
      }
    }
    const size_mm = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    const diag = Math.hypot(size_mm[0], size_mm[1], size_mm[2]);
    let signedVol6 = 0;
    let surfaceArea = 0;
    const triCount = idx.length / 3;
    const triNormals = new Float64Array(triCount * 3);
    const triAreas = new Float64Array(triCount);
    for (let t = 0; t < triCount; t++) {
      const i0 = idx[t * 3] * 3;
      const i1 = idx[t * 3 + 1] * 3;
      const i2 = idx[t * 3 + 2] * 3;
      const ax = pos[i0], ay = pos[i0 + 1], az = pos[i0 + 2];
      const bx = pos[i1], by = pos[i1 + 1], bz = pos[i1 + 2];
      const cx = pos[i2], cy = pos[i2 + 1], cz = pos[i2 + 2];
      // Signed volume contribution: dot(a, cross(b, c))
      signedVol6 += ax * (by * cz - bz * cy) + ay * (bz * cx - bx * cz) + az * (bx * cy - by * cx);
      const ux = bx - ax, uy = by - ay, uz = bz - az;
      const vx = cx - ax, vy = cy - ay, vz = cz - az;
      const nx = uy * vz - uz * vy;
      const ny = uz * vx - ux * vz;
      const nz = ux * vy - uy * vx;
      const nLen = Math.hypot(nx, ny, nz);
      const area = 0.5 * nLen;
      triAreas[t] = area;
      surfaceArea += area;
      if (nLen > 1e-12) {
        triNormals[t * 3] = nx / nLen;
        triNormals[t * 3 + 1] = ny / nLen;
        triNormals[t * 3 + 2] = nz / nLen;
      }
    }

    let planar_faces = 0;
    let cylindrical_faces = 0;
    let other_faces = 0;
    const cylindrical_features = [];

    for (let f = 0; f < faces.length; f++) {
      const { first, last } = faces[f];
      let sumNx = 0, sumNy = 0, sumNz = 0;
      let faceArea = 0;
      let refIdx = -1;
      for (let t = first; t <= last; t++) {
        const a = triAreas[t];
        if (a <= 1e-12) continue;
        if (refIdx < 0) refIdx = idx[t * 3] * 3;
        sumNx += triNormals[t * 3] * a;
        sumNy += triNormals[t * 3 + 1] * a;
        sumNz += triNormals[t * 3 + 2] * a;
        faceArea += a;
      }
      if (faceArea <= 1e-12 || refIdx < 0) {
        other_faces++;
        continue;
      }
      const avgLen = Math.hypot(sumNx, sumNy, sumNz);
      let isPlanar = false;
      if (avgLen > 1e-12) {
        const anx = sumNx / avgLen;
        const any = sumNy / avgLen;
        const anz = sumNz / avgLen;
        let minDot = 1.0;
        for (let t = first; t <= last; t++) {
          if (triAreas[t] <= 1e-12) continue;
          const d = triNormals[t * 3] * anx + triNormals[t * 3 + 1] * any + triNormals[t * 3 + 2] * anz;
          if (d < minDot) minDot = d;
        }
        if (minDot >= 0.999) {
          const px = pos[refIdx], py = pos[refIdx + 1], pz = pos[refIdx + 2];
          const planeTol = Math.max(0.02, 0.002 * diag);
          let maxDist = 0;
          for (let t = first; t <= last; t++) {
            for (let k = 0; k < 3; k++) {
              const vi = idx[t * 3 + k] * 3;
              const dist = Math.abs((pos[vi] - px) * anx + (pos[vi + 1] - py) * any + (pos[vi + 2] - pz) * anz);
              if (dist > maxDist) maxDist = dist;
            }
          }
          if (maxDist <= planeTol) {
            isPlanar = true;
          }
        }
      }
      if (isPlanar) {
        planar_faces++;
        continue;
      }

      // Check cylindrical face via normal covariance smallest eigenvector
      let m00 = 0, m01 = 0, m02 = 0, m11 = 0, m12 = 0, m22 = 0;
      for (let t = first; t <= last; t++) {
        const w = triAreas[t];
        if (w <= 1e-12) continue;
        const nx = triNormals[t * 3], ny = triNormals[t * 3 + 1], nz = triNormals[t * 3 + 2];
        m00 += w * nx * nx;
        m01 += w * nx * ny;
        m02 += w * nx * nz;
        m11 += w * ny * ny;
        m12 += w * ny * nz;
        m22 += w * nz * nz;
      }
      const axis = smallestEigenvector3(m00, m01, m02, m11, m12, m22);
      let maxAxialDot = 0;
      for (let t = first; t <= last; t++) {
        if (triAreas[t] <= 1e-12) continue;
        const d = Math.abs(triNormals[t * 3] * axis[0] + triNormals[t * 3 + 1] * axis[1] + triNormals[t * 3 + 2] * axis[2]);
        if (d > maxAxialDot) maxAxialDot = d;
      }
      let isCyl = false;
      if (maxAxialDot <= 0.06) {
        const { u, v } = orthonormalBasis(axis);
        const seen = new Set();
        const pts2d = [];
        let zMin = Infinity;
        let zMax = -Infinity;
        for (let t = first; t <= last; t++) {
          for (let k = 0; k < 3; k++) {
            const vIdx = idx[t * 3 + k];
            if (seen.has(vIdx)) continue;
            seen.add(vIdx);
            const x = pos[vIdx * 3], y = pos[vIdx * 3 + 1], z = pos[vIdx * 3 + 2];
            const pu = x * u[0] + y * u[1] + z * u[2];
            const pv = x * v[0] + y * v[1] + z * v[2];
            const pa = x * axis[0] + y * axis[1] + z * axis[2];
            pts2d.push([pu, pv]);
            if (pa < zMin) zMin = pa;
            if (pa > zMax) zMax = pa;
          }
        }
        const circle = fitCircle2D(pts2d);
        if (circle && circle.r >= 0.1 && circle.maxErr <= Math.max(0.08, 0.03 * circle.r)) {
          isCyl = true;
          const zMid = 0.5 * (zMin + zMax);
          const center_mm = [
            circle.cx * u[0] + circle.cy * v[0] + zMid * axis[0],
            circle.cx * u[1] + circle.cy * v[1] + zMid * axis[1],
            circle.cx * u[2] + circle.cy * v[2] + zMid * axis[2],
          ];
          let radialDotSum = 0;
          for (let t = first; t <= last; t++) {
            const w = triAreas[t];
            if (w <= 1e-12) continue;
            const i0 = idx[t * 3] * 3, i1 = idx[t * 3 + 1] * 3, i2 = idx[t * 3 + 2] * 3;
            const tx = (pos[i0] + pos[i1] + pos[i2]) / 3 - center_mm[0];
            const ty = (pos[i0 + 1] + pos[i1 + 1] + pos[i2 + 1]) / 3 - center_mm[1];
            const tz = (pos[i0 + 2] + pos[i1 + 2] + pos[i2 + 2]) / 3 - center_mm[2];
            const proj = tx * axis[0] + ty * axis[1] + tz * axis[2];
            const rx = tx - proj * axis[0];
            const ry = ty - proj * axis[1];
            const rz = tz - proj * axis[2];
            radialDotSum += w * (rx * triNormals[t * 3] + ry * triNormals[t * 3 + 1] + rz * triNormals[t * 3 + 2]);
          }
          cylindrical_features.push({
            axis,
            center_mm,
            radius_mm: circle.r,
            diameter_mm: circle.r * 2,
            length_mm: Math.max(0, zMax - zMin),
            is_concave: radialDotSum < 0,
          });
        }
      }
      if (isCyl) cylindrical_faces++;
      else other_faces++;
    }

    const volume_mm3 = Math.abs(signedVol6) / 6.0;
    return {
      name: mesh.name,
      volume_mm3,
      volume_in3: volume_mm3 / MM3_PER_IN3,
      surface_area_mm2: surfaceArea,
      surface_area_in2: surfaceArea / MM2_PER_IN2,
      min_mm: min,
      max_mm: max,
      size_mm,
      size_in: size_mm.map((v) => v / MM_PER_INCH),
      triangle_count: triCount,
      face_count: faces.length,
      planar_faces,
      cylindrical_faces,
      other_faces,
      cylindrical_features,
    };
  }

  /** Builds the pre-tessellation/B-rep metadata summary block for a converted CAD file. */
  function extractBrepSummary(bytes, format, meshes) {
    const unitInfo = detectStepUnits(bytes, format);
    const solids = meshes.map(analyzeSolidBrep);
    let total_volume_mm3 = 0;
    let total_surface_area_mm2 = 0;
    let total_planar_faces = 0;
    let total_cylindrical_faces = 0;
    let total_other_faces = 0;
    for (const s of solids) {
      total_volume_mm3 += s.volume_mm3;
      total_surface_area_mm2 += s.surface_area_mm2;
      total_planar_faces += s.planar_faces;
      total_cylindrical_faces += s.cylindrical_faces;
      total_other_faces += s.other_faces;
    }
    return {
      source_format: format,
      source_units: unitInfo.source_units,
      units_scale_to_mm: unitInfo.units_scale_to_mm,
      step_entity_counts: unitInfo.step_entity_counts,
      solid_count: solids.length,
      total_volume_mm3,
      total_volume_in3: total_volume_mm3 / MM3_PER_IN3,
      total_surface_area_mm2,
      total_surface_area_in2: total_surface_area_mm2 / MM2_PER_IN2,
      total_planar_faces,
      total_cylindrical_faces,
      total_other_faces,
      solids,
    };
  }

  /** Encodes checked meshes as a version 3 scene file. */
  function encodeScene(meshes, src, extra = null) {
    // Typed arrays are in host byte order; refuse to run where that is not little-endian rather
    // than write a scene the decoders would misread.
    if (new Uint8Array(new Uint32Array([1]).buffer)[0] !== 1) fail('this host is big-endian');
    const arrays = [];
    let offset = 0;
    const push = (typed) => {
      const range = [offset, typed.length];
      arrays.push(typed);
      offset += typed.byteLength;
      return range;
    };
    const entries = meshes.map((m) => {
      const pos = push(Float32Array.from(m.pos));
      const nrm = push(Float32Array.from(m.nrm));
      const idx = push(Uint32Array.from(m.idx));
      const fac = push(Uint32Array.from(m.faces.flatMap((f) => [f.first, f.last])));
      return { name: m.name, color: m.color, pos, nrm, idx, fac };
    });
    const headerObj = extra && typeof extra === 'object'
      ? { v: SCENE_VERSION, meshes: entries, src, ...extra }
      : { v: SCENE_VERSION, meshes: entries, src };
    let header = utf8(JSON.stringify(headerObj));
    const pad = (4 - ((4 + header.length) % 4)) % 4;
    const out = new Uint8Array(4 + header.length + pad + offset);
    new DataView(out.buffer).setUint32(0, header.length + pad, true);
    out.set(header, 4);
    out.fill(0x20, 4 + header.length, 4 + header.length + pad);
    let at = 4 + header.length + pad;
    for (const typed of arrays) {
      out.set(new Uint8Array(typed.buffer, typed.byteOffset, typed.byteLength), at);
      at += typed.byteLength;
    }
    return out;
  }

  function readAndCheck(occt, bytes, { name, linear = DEFAULT_LINEAR_MM, angular = DEFAULT_ANGULAR_DEG }) {
    const format = formatOf(name);
    if (!format) fail(`${name}: unknown file type; expected .step, .stp, .iges, .igs or .brep`);
    if (bytes.length === 0) fail(`${name}: the file is empty`);
    const params = {
      linearUnit: 'millimeter',
      linearDeflectionType: 'absolute_value',
      linearDeflection: linear,
      angularDeflection: (angular * Math.PI) / 180,
    };
    const read = { step: occt.ReadStepFile, iges: occt.ReadIgesFile, brep: occt.ReadBrepFile }[format];
    let result;
    try {
      result = read(bytes, params);
    } catch (error) {
      fail(`${name}: OpenCascade stopped while reading it (${error?.message ?? error})`);
    }
    if (!result?.success) fail(`${name}: OpenCascade could not read it as ${format.toUpperCase()}`);
    if (!Array.isArray(result.meshes) || result.meshes.length === 0) fail(`${name}: no shapes with triangles in the file`);

    const nodeNames = meshNames(result);
    const raw = result.meshes.map((mesh, i) => mesh.name || nodeNames.get(i) || `solid-${i + 1}`);
    const names = uniqueNames(raw);
    const meshes = result.meshes.map((mesh, i) => {
      const checked = checkMesh(name, `solid ${i + 1} (${names[i]})`, mesh);
      return { name: names[i], color: meshColor(mesh), ...checked };
    });
    return { format, meshes };
  }

  /**
   * Reads a CAD file's bytes with `occt` and returns the scene file bytes. `name` is the file's
   * name or path (it picks the format and starts every message); `src` is the SHA-256 of
   * `bytes` in hex. Pass `includeBrepSummary: true` to embed the optional `brep_summary` block
   * in the scene header while keeping default mesh output 100% backwards-compatible.
   */
  function convert(occt, bytes, { name, src, linear = DEFAULT_LINEAR_MM, angular = DEFAULT_ANGULAR_DEG, includeBrepSummary = false }) {
    const { format, meshes } = readAndCheck(occt, bytes, { name, linear, angular });
    const extra = includeBrepSummary ? { brep_summary: extractBrepSummary(bytes, format, meshes) } : null;
    return encodeScene(meshes, src, extra);
  }

  /**
   * Reads a CAD file's bytes with `occt` and returns both the scene bytes and extracted
   * `brep_summary` sidecar metadata block.
   */
  function convertWithMetadata(occt, bytes, { name, src, linear = DEFAULT_LINEAR_MM, angular = DEFAULT_ANGULAR_DEG, includeBrepSummary = false }) {
    const { format, meshes } = readAndCheck(occt, bytes, { name, linear, angular });
    const brep_summary = extractBrepSummary(bytes, format, meshes);
    const extra = includeBrepSummary ? { brep_summary } : null;
    return { scene: encodeScene(meshes, src, extra), brep_summary };
  }

  return {
    SCENE_VERSION,
    DEFAULT_LINEAR_MM,
    DEFAULT_ANGULAR_DEG,
    ImportError,
    formatOf,
    uniqueNames,
    checkMesh,
    detectStepUnits,
    extractBrepSummary,
    encodeScene,
    convert,
    convertWithMetadata,
  };
});
