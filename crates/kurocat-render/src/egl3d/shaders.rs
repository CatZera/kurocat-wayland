//! OpenGL ES 3.00 (`#version 300 es`) lineless plush fur, analytical eye, studio metallic/solid,
//! and premultiplied **Overlay Quad** shaders for `Egl3dRenderer`.

#![forbid(unsafe_code)]

/// Unified GLES 3.00 ES vertex shader for all fur-shaded parts (`CAT_BODY`, `EAR`, `ARM`, `TAIL`, `PAW`).
///
/// Performs GPU vertex spine bend, breathing/belly swell, scruff elongation, sleep loaf compacting,
/// and `YXZ` head rotation on `PART_BODY` (`a_meta.y < 0.5`), plus view-ray shoulder root push on
/// `PART_ARM_LEFT` / `PART_ARM_RIGHT` (`2.5 < a_meta.y < 4.5`) so limbs emerge seamlessly from the torso.
pub const FUR_VERT_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec3 a_rest;
layout(location = 3) in vec2 a_meta;

uniform mat4 u_model_view;
uniform mat4 u_proj;
uniform mat3 u_normal_mat;
uniform vec4 u_bend;
uniform vec3 u_head_rot;
uniform vec3 u_torso_extra;

out vec3 v_rest;
out vec3 v_normal_view;
out vec3 v_model_normal;
out vec3 v_view_dir;
out float v_along;
out float v_part_id;

void main() {
    v_rest = a_rest;
    v_along = a_meta.x;
    v_part_id = a_meta.y;

    vec3 local_pos = a_pos;
    vec3 local_nrm = a_normal;

    if (a_meta.y < 0.5) {
        const float HEAD_CY = 1.56;
        const float BODY_H = 1.98;
        const float W_HEAD = 0.9446710;
        const float S_HEAD = 0.8620741;

        float x0 = local_pos.x;
        float y0 = local_pos.y;
        float z0 = local_pos.z;

        float head_w = smoothstep(1.14, 1.44, y0);
        float s_spine = smoothstep(0.14, 1.75, y0);
        float w_torso = pow(max(0.0, s_spine), 1.45);
        float w = mix(w_torso, W_HEAD, head_w);
        float sw = smoothstep(0.18, BODY_H, y0);
        float head_sink_y = HEAD_CY * (1.0 - u_bend.z * S_HEAD);
        float swell = 1.0 + u_bend.w * (1.0 - smoothstep(0.65, 1.30, y0)) * smoothstep(0.0, 0.25, y0);

        vec3 p_def = vec3(x0 * swell, y0, z0 * swell);

        float torso_t = clamp((1.14 - y0) / 1.14, 0.0, 1.0);
        if (torso_t > 0.0001) {
            float rump_w = smoothstep(0.0, 1.0, torso_t);
            float compact_w = smoothstep(0.0, 0.42, torso_t);
            float slim_mul = 1.0 - u_torso_extra.z * compact_w;
            p_def.x *= slim_mul;
            p_def.z *= (slim_mul + u_torso_extra.y * rump_w);
            p_def.y -= u_torso_extra.x * rump_w;
        }

        if (head_w > 0.001) {
            float ax = u_head_rot.x * head_w;
            float ay = u_head_rot.y * head_w;
            float az = u_head_rot.z * head_w;
            float cx = cos(ax), sx = sin(ax);
            float cy = cos(ay), sy = sin(ay);
            float cz = cos(az), sz = sin(az);
            mat3 rot = mat3(
                cy * cz + sy * sx * sz,   cx * sz,   -sy * cz + cy * sx * sz,
               -cy * sz + sy * sx * cz,   cx * cz,    sy * sz + cy * sx * cz,
                sy * cx,                 -sx,         cy * cx
            );
            vec3 rel = vec3(p_def.x, p_def.y - HEAD_CY, p_def.z);
            rel = rot * rel;
            p_def = vec3(rel.x, rel.y + HEAD_CY, rel.z);
            local_nrm = rot * local_nrm;
        }

        float torso_factor = 1.0 - head_w;
        if (torso_factor > 0.001) {
            float dw_approx = 0.68 * torso_factor;
            local_nrm.y -= (u_bend.x * local_nrm.x + u_bend.y * local_nrm.z) * dw_approx;
            local_nrm.y /= max(0.75, 1.0 - u_bend.z * sw * torso_factor);
        }

        float torso_y = p_def.y * (1.0 - u_bend.z * sw);
        float head_rigid_y = p_def.y - HEAD_CY + head_sink_y;
        local_pos = vec3(
            p_def.x + u_bend.x * w,
            mix(torso_y, head_rigid_y, head_w),
            p_def.z + u_bend.y * w
        );
    }

    v_model_normal = normalize(local_nrm);
    v_normal_view = normalize(u_normal_mat * local_nrm);

    vec4 mv = u_model_view * vec4(local_pos, 1.0);
    if (a_meta.y > 2.5 && a_meta.y < 4.5) {
        float root_k = 1.0 - smoothstep(0.0, 0.24, a_meta.x);
        float root_push = 0.072 * root_k * root_k;
        mv.xyz += normalize(mv.xyz) * root_push;
    }

    v_view_dir = normalize(-mv.xyz);
    gl_Position = u_proj * mv;
}
"#;

/// Lineless GLES 3.00 ES fur fragment shader supporting analytical studio key/fill lighting,
/// seated contact `baseAO`, Fresnel velvet rim, and rest-space procedural coat markings across
/// all 8 built-in KuroCat breeds (`black`, `white`, `orange-tabby`, `tuxedo`, `calico`, `siamese`,
/// `ragdoll`, `gray`/`british-shorthair`).
pub const FUR_FRAG_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

in vec3 v_rest;
in vec3 v_normal_view;
in vec3 v_model_normal;
in vec3 v_view_dir;
in float v_along;
in float v_part_id;

uniform vec3 u_fur;
uniform vec3 u_light;
uniform vec3 u_dark;
uniform vec3 u_patch_a;
uniform vec3 u_patch_b;
uniform vec3 u_point;
uniform vec3 u_inner;
uniform vec3 u_paw_color;
uniform vec3 u_ear_outer;
uniform vec3 u_tail_tip;

// u_flags_a = (stripes, muzzle, bib, calico)
uniform vec4 u_flags_a;
// u_flags_b = (tuxedo, points, inner_amt, is_dark_fur)
uniform vec4 u_flags_b;
// u_flags_c = (ear_outer_amt, tail_stripes, tail_gradient, tail_tip_amt)
uniform vec4 u_flags_c;
// u_plush = (plush_amt, plush_silver, plush_ghost)
uniform vec3 u_plush;
uniform float u_opacity;

out vec4 frag_color;

float hash31(vec3 p) {
    p = fract(p * vec3(443.897, 441.423, 437.195));
    p += dot(p, p.yzx + 19.19);
    return fract((p.x + p.y) * p.z);
}

float vnoise3(vec3 p) {
    vec3 i = floor(p);
    vec3 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    float n000 = hash31(i);
    float n100 = hash31(i + vec3(1.0, 0.0, 0.0));
    float n010 = hash31(i + vec3(0.0, 1.0, 0.0));
    float n110 = hash31(i + vec3(1.0, 1.0, 0.0));
    float n001 = hash31(i + vec3(0.0, 0.0, 1.0));
    float n101 = hash31(i + vec3(1.0, 0.0, 1.0));
    float n011 = hash31(i + vec3(0.0, 1.0, 1.0));
    float n111 = hash31(i + vec3(1.0, 1.0, 1.0));
    float nx00 = mix(n000, n100, f.x);
    float nx10 = mix(n010, n110, f.x);
    float nx01 = mix(n001, n101, f.x);
    float nx11 = mix(n011, n111, f.x);
    return mix(mix(nx00, nx10, f.y), mix(nx01, nx11, f.y), f.z);
}

float blob(vec2 p, vec2 c, vec2 r) {
    return 1.0 - smoothstep(0.92, 1.0, length((p - c) / r));
}

float blob3(vec3 p, vec3 c, float r) {
    return 1.0 - smoothstep(r * 0.92, r, length(p - c));
}

float stroke_seg(vec2 p, vec2 a, vec2 b, float w, float taper) {
    vec2 ab = b - a;
    float h = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-5), 0.0, 1.0);
    float r = w * mix(1.0, taper, h);
    return 1.0 - smoothstep(r * 0.84, r, length(p - a - ab * h));
}

float rings(float x, float n, float fill) {
    float f = fract(x * n);
    float d = abs(f - 0.5);
    return 1.0 - smoothstep(fill * 0.5 - 0.03, fill * 0.5, d);
}

void main() {
    float stripes = u_flags_a.x;
    float muzzle = u_flags_a.y;
    float bib_flag = u_flags_a.z;
    float calico = u_flags_a.w;

    float tuxedo = u_flags_b.x;
    float points = u_flags_b.y;
    float inner_amt = u_flags_b.z;
    float is_dark_fur = u_flags_b.w;

    float ear_outer_amt = u_flags_c.x;
    float tail_stripes = u_flags_c.y;
    float tail_gradient = u_flags_c.z;
    float tail_tip_amt = u_flags_c.w;

    vec3 col = u_fur;
    vec3 p = v_rest;
    float light = 0.0;
    float dark = 0.0;
    float inner = 0.0;
    float point = 0.0;
    float pa = 0.0;
    float pb = 0.0;

    bool is_body = v_part_id < 0.5;
    bool is_ear_left = v_part_id > 0.5 && v_part_id < 1.5;
    bool is_ear_right = v_part_id > 1.5 && v_part_id < 2.5;
    bool is_ear = is_ear_left || is_ear_right;
    bool is_arm_left = v_part_id > 2.5 && v_part_id < 3.5;
    bool is_arm_right = v_part_id > 3.5 && v_part_id < 4.5;
    bool is_arm = is_arm_left || is_arm_right;
    bool is_tail = v_part_id > 4.5 && v_part_id < 5.5;
    bool is_paw = v_part_id > 5.5;

    if (is_body) {
        vec3 hp = vec3(p.x / 0.62, (p.y - 1.56) / 0.44, p.z / 0.50);
        float head_zone = smoothstep(1.22, 1.42, p.y);
        float torso_zone = 1.0 - smoothstep(1.18, 1.42, p.y);

        float has_head_mark = points + muzzle + tuxedo + stripes;
        if (has_head_mark > 0.01 && hp.z > -0.10) {
            vec2 q = hp.xy;
            if (points > 0.01) {
                float mask_dist = length((q - vec2(0.0, 0.08)) / vec2(0.95, 0.86));
                float face_point = (1.0 - smoothstep(0.62, 1.04, mask_dist))
                    * smoothstep(-0.35, 0.05, q.y)
                    * smoothstep(-0.08, 0.25, hp.z);
                point = max(point, face_point * head_zone);
            }

            if (muzzle > 0.01 || tuxedo > 0.01) {
                if (stripes > 0.5 && tuxedo < 0.5) {
                    float dl = length((q - vec2(-0.21, -0.28)) / vec2(0.31, 0.26));
                    float dr = length((q - vec2( 0.21, -0.28)) / vec2(0.31, 0.26));
                    float dc = length((q - vec2( 0.0,  -0.39)) / vec2(0.29, 0.17));
                    float hlr = clamp(0.5 + 0.5 * (dr - dl) / 0.10, 0.0, 1.0);
                    float d_cheek = mix(dr, dl, hlr) - 0.10 * hlr * (1.0 - hlr);
                    float hcc = clamp(0.5 + 0.5 * (dc - d_cheek) / 0.08, 0.0, 1.0);
                    float d_muz = mix(dc, d_cheek, hcc) - 0.08 * hcc * (1.0 - hcc);
                    float m_fade = clamp(1.0 - smoothstep(0.66, 1.0, d_muz), 0.0, 1.0);
                    float m_tabby = m_fade * (0.72 + 0.28 * m_fade)
                        * smoothstep(1.18, 1.28, p.y)
                        * smoothstep(0.05, 0.30, hp.z);
                    light = max(light, m_tabby * muzzle);
                } else if (tuxedo > 0.5 && points < 0.5) {
                    float half_w = max(0.0, (0.30 - q.y) * 0.74);
                    float bot_y = -0.52 + 0.24 * q.x * q.x;
                    float d_side = max(0.0, abs(q.x) - half_w) / 0.10;
                    float d_bot = max(0.0, bot_y - q.y) / 0.08;
                    float d_top = max(0.0, q.y - 0.26) / 0.08;
                    float tux_face_d = length(vec3(d_side, d_bot, d_top));
                    float tux_fade = clamp(1.0 - smoothstep(0.25, 1.0, tux_face_d), 0.0, 1.0);
                    float tux_curve = mix(tux_fade, tux_fade * tux_fade, is_dark_fur);
                    light = max(light, tux_curve * smoothstep(1.18, 1.26, p.y) * smoothstep(0.08, 0.32, hp.z) * tuxedo);
                } else {
                    float m = max(
                        max(blob(q, vec2(-0.18, -0.34), vec2(0.28, 0.24)),
                            blob(q, vec2( 0.18, -0.34), vec2(0.28, 0.24))),
                        blob(q, vec2(0.0, -0.54), vec2(0.32, 0.24))
                    );
                    light = max(light, m * muzzle * head_zone);

                    if (tuxedo > 0.01) {
                        float blaze_peak = (1.0 - smoothstep(0.0, 0.14, abs(q.x) - max(0.0, (0.34 - q.y) * 0.72)))
                            * smoothstep(-0.75, -0.25, q.y)
                            * (1.0 - smoothstep(0.26, 0.42, q.y))
                            * smoothstep(0.12, 0.36, hp.z);
                        light = max(light, max(m, blaze_peak) * tuxedo * head_zone);
                    }
                }
            }

            if (stripes > 0.01) {
                float mk = stroke_seg(q, vec2(0.0, 0.36), vec2(0.0, 0.82), 0.072, 0.52);
                mk = max(mk, stroke_seg(vec2(abs(q.x), q.y), vec2(0.16, 0.34), vec2(0.30, 0.80), 0.062, 0.44));
                mk = max(mk, stroke_seg(vec2(abs(q.x), q.y), vec2(0.66, 0.04), vec2(0.96, 0.14), 0.058, 0.42));
                mk = max(mk, stroke_seg(vec2(abs(q.x), q.y), vec2(0.68, -0.18), vec2(0.96, -0.12), 0.052, 0.42));
                dark = max(dark, mk * stripes * head_zone * smoothstep(0.05, 0.30, hp.z));
            }
        }

        if (bib_flag > 0.01 || (tuxedo > 0.01 && points < 0.5) || stripes > 0.01) {
            float ang = abs(atan(p.x, p.z));
            if (bib_flag > 0.01 || (tuxedo > 0.01 && points < 0.5)) {
                if (stripes > 0.5 && tuxedo < 0.5) {
                    float w_ang = mix(0.48, 0.54, smoothstep(0.08, 0.50, p.y));
                    float dy = max(0.0, p.y - 0.68) / 0.52;
                    float dx = ang / w_ang;
                    float belly_d = length(vec2(dx, dy));
                    float belly_fade = clamp(1.0 - smoothstep(0.58, 1.0, belly_d), 0.0, 1.0);
                    float bib = belly_fade * (0.72 + 0.28 * belly_fade) * smoothstep(0.05, 0.35, p.z);
                    light = max(light, bib * bib_flag);
                } else if (tuxedo > 0.5 && points < 0.5) {
                    float w_ang = mix(0.58, 0.66, smoothstep(0.08, 0.50, p.y));
                    float dy = max(0.0, p.y - 0.72) / 0.56;
                    float dx = ang / w_ang;
                    float belly_d = length(vec2(dx, dy));
                    float belly_fade = clamp(1.0 - smoothstep(0.58, 1.0, belly_d), 0.0, 1.0);
                    float belly_curve = mix(belly_fade * (0.72 + 0.28 * belly_fade), belly_fade * belly_fade, is_dark_fur);
                    float bib = belly_curve * smoothstep(0.05, 0.35, p.z);
                    light = max(light, bib * max(bib_flag, tuxedo));
                } else if (points < 0.5) {
                    float bib_w = mix(0.46, 0.74, smoothstep(0.45, 1.35, p.y));
                    float bib = (1.0 - smoothstep(bib_w * 0.88, bib_w, ang)) * (1.0 - smoothstep(1.30, 1.48, p.y));
                    light = max(light, bib * max(bib_flag, tuxedo));
                }
            }

            if (stripes > 0.01) {
                float wave = p.y * 0.88 + 0.05 * sin(ang * 3.0);
                float reach = smoothstep(0.55, 1.05, ang);
                float band = rings(wave, 5.2, 0.36 * reach) * step(0.18, p.y) * torso_zone;
                dark = max(dark, band * stripes);
            }
        }

        if (calico > 0.01) {
            // Large asymmetrical calico ginger & charcoal head + flank blocks
            vec3 q_a = vec3(p.x + 0.70 + (p.y - 0.62) * 0.12, p.y - 0.72, p.z - 0.20) / vec3(0.56, 0.58, 0.88);
            float flank_a = 1.0 - smoothstep(0.93, 1.0, length(q_a));
            float by_b = (p.y - 0.54) - (p.x - 0.64) * 0.48;
            vec3 q_b = vec3((p.x - 0.68) / 0.56, by_b / 0.42, (p.z - 0.18) / 0.88);
            float flank_b = 1.0 - smoothstep(0.93, 1.0, length(q_b));
            pa = max(blob3(p, vec3(-0.38, 1.82, 0.14), 0.44), flank_a);
            pb = max(blob3(p, vec3( 0.44, 1.76, 0.06), 0.40), flank_b);
        }
    } else if (is_ear) {
        float ear_abs_y = abs(p.y);
        point = smoothstep(0.02, 0.18, ear_abs_y);
        float r_max = mix(0.24, 0.0, clamp((ear_abs_y + 0.05) / 0.36, 0.0, 1.0));
        inner = (1.0 - smoothstep(0.46, 0.58, abs(p.x) / max(r_max, 0.001)))
            * smoothstep(0.03, 0.075, p.y)
            * (1.0 - smoothstep(0.23, 0.27, p.y))
            * smoothstep(-0.02, 0.04, p.z);
        if (is_ear_left) {
            pa = 1.0;
            pb = 0.0;
        } else {
            pa = 0.0;
            pb = 1.0;
        }
    } else if (is_arm) {
        dark = max(dark, rings(v_along, 3.0, 0.34) * smoothstep(0.26, 0.36, v_along) * stripes);
        vec3 arm_n = normalize(v_model_normal);
        if (is_arm_left) {
            // Calico long rounded ginger sleeve on viewer-left arm
            float l_cut = 0.78 - max(0.0, arm_n.x) * 0.08;
            pa = 1.0 - smoothstep(l_cut - 0.05, l_cut, v_along);
        } else {
            // Calico compact upper-outer charcoal patch on viewer-right arm
            float r_ex = min(0.0, (arm_n.x - 0.64) + (v_along - 0.28) * 0.95) / 0.64;
            float r_ey = (v_along - 0.28) / 0.30;
            pb = 1.0 - smoothstep(0.90, 1.0, length(vec2(r_ex, r_ey)));
        }
        if (points > 0.5 && tuxedo < 0.5) {
            // Siamese smooth seal-point lower forearm stockings
            point = smoothstep(0.34, 0.86, v_along);
        } else if (points > 0.5 && tuxedo > 0.5 && is_arm_right) {
            // Ragdoll signature taupe oval forearm spot on right arm
            float spot_band = 1.0 - smoothstep(0.05, 0.14, abs(v_along - 0.62));
            float front_face = smoothstep(-0.15, 0.45, arm_n.z);
            point = spot_band * front_face * 0.82;
        }
    } else if (is_tail) {
        dark = max(dark, rings(v_along, 5.0, 0.40) * step(0.16, v_along) * tail_stripes);
        dark = max(dark, smoothstep(0.88, 0.91, v_along) * tail_stripes);
        // Calico ringed tail alternating ginger & charcoal bands
        pa = rings(v_along + 0.14, 1.0, 0.32);
        pb = 1.0 - pa;
        point = max(point, smoothstep(0.0, 0.34, v_along) * points);
        light = max(light, smoothstep(0.85, 0.90, v_along) * tuxedo * (1.0 - points));
    }

    if (is_paw) {
        col = u_paw_color;
    } else {
        if (is_ear) {
            col = mix(col, u_ear_outer, ear_outer_amt * smoothstep(0.01, 0.18, abs(p.y)));
        }
        col = mix(col, u_patch_a, pa * calico);
        col = mix(col, u_patch_b, pb * calico);
        col = mix(col, u_point, point * points);
        if (is_tail) {
            vec3 tail_stripe_col = mix(u_dark, u_tail_tip, tail_tip_amt);
            col = mix(col, tail_stripe_col, dark);
            col = mix(col, u_light, light);
            float t_tip_start = mix(0.70, 0.18, tail_gradient);
            float t_tip_end = mix(0.90, 0.88, tail_gradient);
            col = mix(col, u_tail_tip, smoothstep(t_tip_start, t_tip_end, v_along) * tail_tip_amt * (1.0 - tail_stripes));
        } else {
            col = mix(col, u_dark, dark);
            col = mix(col, u_light, light);
            col = mix(col, u_inner, inner * inner_amt);
        }
    }

    // Lineless analytical half-Lambert studio key + warm hemisphere fill + contact baseAO + Fresnel velvet rim
    vec3 n = normalize(v_normal_view);
    vec3 v = normalize(v_view_dir);
    float ndv = clamp(dot(n, v), 0.0, 1.0);
    float key_lit = dot(n, vec3(-0.2785, 0.7361, 0.6167));
    float fill_lit = dot(n, vec3(0.7510, 0.3108, 0.5827));

    float base_ao = 1.0;
    if (is_body) {
        float ear_join = smoothstep(1.66, 1.94, p.y);
        key_lit = mix(key_lit, max(key_lit, 0.56), ear_join * 0.55);
        base_ao = mix(0.84, 1.0, smoothstep(0.0, 0.24, p.y));
    } else if (is_ear) {
        key_lit = mix(key_lit, 0.56, 0.48);
    }

    float arm_root_blend = 0.0;
    if (is_arm) {
        arm_root_blend = 1.0 - smoothstep(0.04, 0.38, v_along);
        key_lit = mix(key_lit, max(key_lit, 0.50), arm_root_blend * 0.65);
    }

    if (is_dark_fur > 0.5) {
        float velvet_key = pow(max(0.0, key_lit), 1.65);
        float velvet_fill = max(0.0, fill_lit) * 0.16;
        vec3 sheen = vec3(0.016, 0.018, 0.024) * (velvet_key + velvet_fill);
        vec3 rim_glow = vec3(0.032, 0.036, 0.048) * pow(1.0 - ndv, 2.6) * (1.0 - arm_root_blend);
        col = (col + sheen + rim_glow) * base_ao;
    } else {
        float wrap = key_lit * 0.5 + 0.5;
        float shade_mul = mix(0.84, 1.08, smoothstep(0.12, 0.92, wrap));
        col *= shade_mul * base_ao;
        col += vec3(0.036, 0.032, 0.028) * max(0.0, key_lit) * 0.45;
        float rim_soft = is_arm ? mix(0.15, 0.0, arm_root_blend) : mix(0.12, 0.03, u_plush.x);
        col *= 1.0 - rim_soft * pow(1.0 - ndv, 2.2);
        // Subtle warm velvet rim lift on upper silhouette
        col += vec3(0.028, 0.030, 0.036) * pow(1.0 - ndv, 2.8) * (1.0 - arm_root_blend) * (0.4 + 0.6 * max(0.0, n.y));
    }

    // British Shorthair (`gray`) plush combed velvet grain, chubby muzzle/belly silver frost & ghost rings
    if (u_plush.x > 0.01) {
        float p_amt = u_plush.x;
        if (is_body) {
            vec3 hp_p = vec3(p.x / 0.62, (p.y - 1.56) / 0.44, p.z / 0.50);
            float h_zone = smoothstep(1.20, 1.44, p.y);
            float t_zone = 1.0 - h_zone;
            vec3 torso_coord = vec3(p.x * 14.5, p.y * 5.0, p.z * 14.5);
            vec3 tuft_coord = vec3(p.x * 7.6 + sin(p.y * 4.8) * 0.42, p.y * 4.2, p.z * 7.6);
            vec3 face_coord = vec3(hp_p.x * 12.5, hp_p.y * 14.0, hp_p.z * 12.5);
            float n_fine = vnoise3(mix(torso_coord, face_coord, h_zone));
            float n_tuft = vnoise3(mix(tuft_coord, face_coord * 0.58, h_zone));
            float fur_grain = (n_tuft - 0.5) * 0.55 + (n_fine - 0.5) * 0.35;

            float face_calm = h_zone
                * (1.0 - smoothstep(0.28, 0.72, length(hp_p.xy - vec2(0.0, 0.04))))
                * smoothstep(0.15, 0.55, hp_p.z);
            col *= 1.0 + fur_grain * mix(0.32, 0.09, face_calm) * p_amt;

            float muz_l = blob(hp_p.xy, vec2(-0.20, -0.31), vec2(0.27, 0.21));
            float muz_r = blob(hp_p.xy, vec2( 0.20, -0.31), vec2(0.27, 0.21));
            float chin_pad = blob(hp_p.xy, vec2(0.0, -0.52), vec2(0.24, 0.17));
            float muz_frost = clamp(max(max(muz_l, muz_r), chin_pad) * 0.75, 0.0, 1.0)
                * h_zone
                * smoothstep(0.08, 0.48, hp_p.z);
            float belly_front = smoothstep(0.06, 0.62, p.z / max(0.25, length(p.xz)))
                * t_zone
                * smoothstep(0.06, 0.36, p.y)
                * (1.0 - smoothstep(0.95, 1.32, p.y));
            vec3 silver_tip = mix(col * 1.24 + vec3(0.024, 0.028, 0.036), vec3(0.60, 0.64, 0.72), 0.28);
            col = mix(col, silver_tip, clamp((muz_frost * 0.45 + belly_front * 0.38) * p_amt, 0.0, 0.42));
        } else if (is_tail || is_arm) {
            float ring_n = is_tail ? 5.2 : 4.0;
            float ghost_ring = rings(v_along, ring_n, 0.36) * smoothstep(0.16, 0.34, v_along);
            col *= 1.0 - ghost_ring * 0.13 * u_plush.z * p_amt;
        }
        float rim_velvet = pow(1.0 - ndv, 2.15);
        col += vec3(0.082, 0.095, 0.116) * rim_velvet * u_plush.y * p_amt * (1.0 - arm_root_blend);
    }

    col = clamp(col, 0.0, 1.0);
    frag_color = vec4(col * u_opacity, u_opacity);
}
"#;

/// Curved face-conforming GLES 3.00 ES vertex shader for analytical eyes and soft cheek blush pads.
pub const EYE_VERT_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

layout(location = 0) in vec3 a_pos;
layout(location = 2) in vec3 a_rest;

uniform mat4 u_mvp;

out vec2 v_eye_uv;

void main() {
    v_eye_uv = a_rest.xy;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
"#;

/// Curved face-conforming analytical GLES 3.00 ES eye & blush fragment shader (NO dark cartoon socket outline!):
/// - Soft vertical glass-cabochon iris gradient per breed + subtle internal limbal ring
/// - Gaze-shifted pupil (`u_pupil_center`), dynamic `u_pupil_rad` (`pupil_dilation`), round/feline-oval shape
/// - Glossy catchlights (`none`, `single`, `double`, `star`) + Love heart SDF sparkle (`♥`)
/// - Smooth eyelid blink/sleep closure (`︶`), happy upturned crescent (`◠`), nose-boop chevron squeeze (`> <`),
///   angry slanted brow cut, lazy squint, and spinning shake-to-dizzy Archimedean spirals (`🌀`).
pub const EYE_FRAG_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

in vec2 v_eye_uv;

uniform float u_mode;
uniform float u_side;
uniform vec3 u_eye_top;
uniform vec3 u_eye_bottom;
uniform vec3 u_pupil_col;
uniform vec3 u_lid_col;
uniform vec2 u_pupil_center;
uniform vec2 u_pupil_rad;
// u_style = (round_pupil, catchlight_style, limbal_amt, upper_lash)
uniform vec4 u_style;
// u_expr_a = (blink, happy, boop, angry)
uniform vec4 u_expr_a;
// u_expr_b = (squint, love, dizzy, dizzy_phase)
uniform vec4 u_expr_b;
uniform float u_eyeliner_amt;
uniform float u_blush_alpha;
uniform float u_opacity;

out vec4 frag_color;

float seg_dist(vec2 p, vec2 a, vec2 b) {
    vec2 ab = b - a;
    float t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-5), 0.0, 1.0);
    return length(p - (a + ab * t));
}

float sd_heart(vec2 p) {
    p.x = abs(p.x);
    if (p.y + p.x > 1.0) {
        return sqrt(dot(p - vec2(0.25, 0.75), p - vec2(0.25, 0.75))) - sqrt(2.0) / 4.0;
    }
    float d1 = dot(p - vec2(0.0, 1.0), p - vec2(0.0, 1.0));
    float k = 0.5 * max(p.x + p.y, 0.0);
    float d2 = dot(p - vec2(k, k), p - vec2(k, k));
    float s = sign(p.x - p.y);
    return sqrt(min(d1, d2)) * s;
}

void main() {
    // Mode 1: Soft radial cheek blush pad
    if (u_mode > 0.5) {
        float r_b = length(v_eye_uv);
        if (r_b >= 1.0) {
            discard;
        }
        float a_b = pow(1.0 - r_b, 1.75) * u_blush_alpha;
        if (a_b < 0.004) {
            discard;
        }
        vec3 b_col = clamp(u_eye_top, 0.0, 1.0);
        frag_color = vec4(b_col * (a_b * u_opacity), a_b);
        return;
    }

    float blink = u_expr_a.x;
    float happy = u_expr_a.y;
    float boop = u_expr_a.z;
    float angry = u_expr_a.w;

    float squint = u_expr_b.x;
    float love = u_expr_b.y;
    float dizzy = u_expr_b.z;
    float dizzy_phase = u_expr_b.w;

    // 1. Nose-boop `> <` inward chevron squeeze
    if (boop > 0.45 && dizzy < 0.35) {
        float ix = -v_eye_uv.x * u_side;
        vec2 q = vec2(ix, v_eye_uv.y);
        float d_up = seg_dist(q, vec2(-0.62, 0.46), vec2(0.52, 0.0));
        float d_dn = seg_dist(q, vec2(-0.62, -0.46), vec2(0.52, 0.0));
        float d = min(d_up, d_dn);
        float fw = max(fwidth(d), 0.022);
        float a = 1.0 - smoothstep(0.115 - fw, 0.115 + fw, d);
        if (a < 0.008) {
            discard;
        }
        vec3 l_col = clamp(u_lid_col, 0.0, 1.0);
        frag_color = vec4(l_col * (a * u_opacity), a);
        return;
    }

    // 2. Happy / head-pet / chin-scratch upturned crescent `◠`
    if (happy > 0.52 && dizzy < 0.35) {
        float x = v_eye_uv.x;
        float span = 0.76;
        float nx = clamp(x / span, -1.0, 1.0);
        float arc_y = -0.10 + 0.42 * (1.0 - nx * nx);
        float dx_out = max(0.0, abs(x) - span);
        float dist = length(vec2(dx_out, v_eye_uv.y - arc_y));
        float half_w = 0.108 * (0.55 + 0.45 * (1.0 - nx * nx));
        float fw = max(fwidth(dist), 0.020);
        float a = 1.0 - smoothstep(half_w - fw, half_w + fw, dist);
        if (a < 0.008) {
            discard;
        }
        vec3 l_col = clamp(u_lid_col, 0.0, 1.0);
        frag_color = vec4(l_col * (a * u_opacity), a);
        return;
    }

    // 3. Full blink / deep-sleep / wink closed U-arc `︶`
    if (blink > 0.86 && dizzy < 0.35) {
        float x = v_eye_uv.x;
        float span = 0.76;
        float nx = clamp(x / span, -1.0, 1.0);
        float arc_y = 0.05 - 0.32 * (1.0 - nx * nx);
        float dx_out = max(0.0, abs(x) - span);
        float dist = length(vec2(dx_out, v_eye_uv.y - arc_y));
        float half_w = 0.098 * (0.55 + 0.45 * (1.0 - nx * nx));
        float fw = max(fwidth(dist), 0.020);
        float a = 1.0 - smoothstep(half_w - fw, half_w + fw, dist);
        if (a < 0.008) {
            discard;
        }
        vec3 l_col = clamp(u_lid_col, 0.0, 1.0);
        frag_color = vec4(l_col * (a * u_opacity), a);
        return;
    }

    // 4. Open / animated analytical iris (subtle cheeky outward tilt ±0.09 rad)
    float tilt = u_side * -0.09;
    float ct = cos(tilt);
    float st = sin(tilt);
    vec2 rot_uv = vec2(v_eye_uv.x * ct - v_eye_uv.y * st, v_eye_uv.x * st + v_eye_uv.y * ct);
    vec2 p = rot_uv / vec2(0.885, 0.855);

    float r = length(p);
    float aa = max(fwidth(r), 0.018);
    float outer_mask = 1.0 - smoothstep(1.0 - aa, 1.0 + aa, r);

    float lid_alpha = 1.0;
    float lid_shadow = 0.0;
    float lash_mask = 0.0;

    // Optional soft Ragdoll sculpted upper lash arch (not a full socket outline)
    if (u_style.w > 0.5 && dizzy < 0.4 && angry < 0.05 && blink < 0.15) {
        float ox = clamp(p.x * u_side, -1.02, 1.02);
        float upper_arch = 0.82 + 0.16 * ox - 0.58 * ox * ox;
        outer_mask *= 1.0 - smoothstep(upper_arch - aa, upper_arch + aa, p.y);
        float perp = abs(p.y - upper_arch) / sqrt(1.0 + (0.16 - 1.16 * ox) * (0.16 - 1.16 * ox));
        float lw = mix(0.022, 0.055, smoothstep(-0.95, 0.55, ox));
        lash_mask = (1.0 - smoothstep(lw - aa, lw + aa, perp)) * smoothstep(-1.0, -0.90, ox) * (1.0 - smoothstep(0.98, 1.06, ox));
        lid_shadow = max(lid_shadow, smoothstep(-0.22, 0.0, p.y - upper_arch) * 0.18 * outer_mask);
    }

    // Animated upper eyelid (partial blink, angry slanted brow, or lazy squint)
    float upper_cut = max(blink, max(angry, squint * 0.72));
    if (upper_cut > 0.01) {
        float blink_y = mix(1.08, -0.62, clamp(blink / 0.86, 0.0, 1.0));
        float angry_y = angry > 0.01 ? (mix(1.16, 0.18, angry) + u_side * p.x * 0.36 * angry) : 2.0;
        float squint_y = squint > 0.01 ? mix(1.06, 0.16, squint) : 2.0;
        float lid_y = min(blink_y, min(angry_y, squint_y));
        float lid_dist = p.y - lid_y;
        float lash_h = 0.085 * smoothstep(0.04, 0.28, upper_cut);
        if (lid_dist > lash_h + aa) {
            discard;
        }
        lid_alpha *= 1.0 - smoothstep(lash_h - aa, lash_h + aa, lid_dist);
        lash_mask = max(lash_mask, smoothstep(-aa, aa, lid_dist) * 0.85);
        lid_shadow = max(lid_shadow, smoothstep(-0.24, 0.0, lid_dist) * 0.20 * upper_cut);
    }

    // Lower lid rise during lazy squint or partial happy smile
    float lower_cut = max(squint * 0.68, happy * 0.55);
    if (lower_cut > 0.01) {
        float low_y = mix(-1.04, -0.26, lower_cut) - 0.05 * p.x * p.x;
        float low_dist = low_y - p.y;
        if (low_dist > 0.06 + aa) {
            discard;
        }
        lid_alpha *= 1.0 - smoothstep(0.06 - aa, 0.06 + aa, low_dist);
    }

    float alpha = max(outer_mask, lash_mask) * lid_alpha;
    if (alpha < 0.006) {
        discard;
    }

    // Soft vertical glass-cabochon iris gradient + internal lower crescent + subtle limbal ring
    float ty = clamp(0.5 - p.y * 0.5, 0.0, 1.0);
    vec3 col = mix(u_eye_top, u_eye_bottom, ty);
    col *= mix(1.0, 0.88, smoothstep(0.26, 0.94, p.y));
    float crescent = smoothstep(0.08, 0.85, -p.y) * (1.0 - smoothstep(0.68, 0.94, r));
    col = mix(col, min(col * 1.18 + vec3(0.04), vec3(1.0)), crescent * 0.36);

    float limbal = smoothstep(0.84, 0.98, r);
    col = mix(col, col * 0.52 + vec3(0.01), limbal * u_style.z);
    if (u_eyeliner_amt > 0.01) {
        float liner_start = mix(0.87, 0.81, smoothstep(-0.35, 0.65, p.y));
        float liner_ring = smoothstep(liner_start, 0.96, r);
        vec3 liner_col = mix(u_pupil_col, u_lid_col, 0.30);
        col = mix(col, liner_col, liner_ring * u_eyeliner_amt * 0.88);
    }

    // Gaze-shifted pupil strictly clipped inside iris
    vec2 pd = (p - u_pupil_center) / max(u_pupil_rad, vec2(0.06));
    float pr;
    if (u_style.x < 0.5) {
        // Sleek feline vertical oval / soft almond slit
        float pinch = mix(0.86, 1.0, clamp(u_pupil_rad.x / 0.45, 0.0, 1.0));
        pr = length(vec2(pd.x / max(pinch, 0.35), pd.y));
    } else {
        pr = length(pd);
    }
    float paa = max(fwidth(pr), 0.030);
    float pupil_mask = (1.0 - smoothstep(1.0 - paa, 1.0 + paa, pr)) * (1.0 - smoothstep(0.90, 0.96, r));
    col = mix(col, u_pupil_col, pupil_mask);
    col *= 1.0 - lid_shadow;

    // Glossy catchlights (0 = none, 1 = single dot, 2 = classic double dot, 3 = star sparkle)
    float catch_style = u_style.y;
    if (catch_style > 0.5 && dizzy < 0.5) {
        float hi = 0.0;
        if (catch_style > 2.5) {
            vec2 sp = max(abs(p - u_pupil_center) / vec2(0.36, 0.40), vec2(1e-4));
            float star_r = pow(pow(sp.x, 0.52) + pow(sp.y, 0.52), 1.92);
            float h_star = 1.0 - smoothstep(0.66, 0.84, star_r);
            float h1 = 1.0 - smoothstep(0.08, 0.11, length(p - (u_pupil_center * 0.80 + vec2(-0.34, 0.36))));
            hi = max(h_star, h1);
        } else if (catch_style < 1.5) {
            vec2 d1 = p - (u_pupil_center * 0.42 + vec2(-0.24, 0.28));
            hi = 1.0 - smoothstep(0.155, 0.195, length(d1));
        } else {
            vec2 d1 = p - (u_pupil_center * 0.42 + vec2(-0.28, 0.32));
            vec2 d2 = p - (u_pupil_center * 0.34 + vec2( 0.28, -0.29));
            float h1 = 1.0 - smoothstep(0.175, 0.215, length(d1));
            float h2 = 1.0 - smoothstep(0.080, 0.115, length(d2));
            hi = max(h1, h2);
        }
        hi *= 1.0 - smoothstep(0.89, 0.96, r);
        col = mix(col, vec3(1.0), clamp(hi, 0.0, 1.0));
    }

    // Love heart sparkle overlay (`♥`) inside the dilated pupil
    if (love > 0.05 && dizzy < 0.5) {
        vec2 hp = (p - (u_pupil_center * 0.65 + vec2(0.0, -0.16))) / 0.42;
        hp.y += 0.52;
        float hd = sd_heart(hp);
        float h_fw = max(fwidth(hd), 0.035);
        float heart_mask = (1.0 - smoothstep(-h_fw, h_fw, hd)) * (1.0 - smoothstep(0.88, 0.95, r));
        vec3 heart_col = mix(vec3(1.0, 0.62, 0.76), vec3(1.0, 0.95, 0.97), smoothstep(-0.35, 0.0, -hd));
        col = mix(col, heart_col, heart_mask * clamp(love, 0.0, 1.0));
    }

    // Spinning Archimedean dizzy spirals (`蚊香眼 🌀`)
    if (dizzy > 0.01) {
        float turns = 2.25;
        float ang = atan(p.y, p.x);
        float spiral_coord = r * turns + (u_side * ang - dizzy_phase) / 6.2831853;
        float d_arm = abs(fract(spiral_coord + 0.5) - 0.5);
        float fw = max(fwidth(r) * turns, 0.045);
        float arm_w = mix(0.24, 0.19, r);
        float arm_mask = 1.0 - smoothstep(arm_w - fw, arm_w + fw, d_arm);
        float center_dot = 1.0 - smoothstep(0.06, 0.12, r);
        float spiral_mask = max(arm_mask, center_dot) * (1.0 - smoothstep(0.84, 0.94, r));

        vec3 dizzy_bg = min(mix(u_eye_top, u_eye_bottom, ty) * 1.08 + vec3(0.03), vec3(1.0));
        dizzy_bg = mix(dizzy_bg, dizzy_bg * 0.52 + vec3(0.01), limbal * u_style.z);
        vec3 dizzy_col = mix(dizzy_bg, u_pupil_col, spiral_mask);

        vec2 glint_pos = vec2(cos(dizzy_phase * 0.45 * u_side), sin(dizzy_phase * 0.45 * u_side)) * 0.34;
        float glint = (1.0 - smoothstep(0.11, 0.17, length(p - glint_pos))) * (1.0 - smoothstep(0.84, 0.94, r));
        dizzy_col = mix(dizzy_col, vec3(1.0), glint * 0.52);
        col = mix(col, dizzy_col, clamp(dizzy, 0.0, 1.0));
    }

    if (lash_mask > 0.005) {
        col = mix(col, u_lid_col, clamp(lash_mask * (1.0 - outer_mask * 0.35), 0.0, 1.0));
    }

    col = clamp(col, 0.0, 1.0);
    frag_color = vec4(col * (alpha * u_opacity), alpha);
}
"#;

/// Studio-lit metallic / satin / matte solid vertex shader for nose, mouth, whiskers, eyebrows,
/// paw pads, blep tongue, collar strap, metallic bell, and UV-mapped engraved 3D fish name tag.
pub const SOLID_VERT_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec3 a_rest;

uniform mat4 u_model_view;
uniform mat4 u_proj;
uniform mat3 u_normal_mat;

out vec3 v_normal_view;
out vec3 v_view_dir;
out vec3 v_uv_mask;

void main() {
    vec4 mv = u_model_view * vec4(a_pos, 1.0);
    v_normal_view = normalize(u_normal_mat * a_normal);
    v_view_dir = normalize(-mv.xyz);
    v_uv_mask = a_rest;
    gl_Position = u_proj * mv;
}
"#;

/// Studio-lit metallic / satin / matte solid fragment shader (`#version 300 es`) with an
/// UV-mapped engraved fish-tag plaque branch (`u_tag_mode > 0.5 && v_uv_mask.z > 0.5`) that
/// samples the cached `u_tag_tex` inscription and sweeps a diagonal metallic glint (`u_glint`).
pub const SOLID_FRAG_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

in vec3 v_normal_view;
in vec3 v_view_dir;
in vec3 v_uv_mask;

uniform vec3 u_base_rgb;
uniform vec3 u_rim_rgb;
// u_mat_params = (spec_strength, spec_power, rim_strength)
uniform vec3 u_mat_params;
uniform float u_opacity;
uniform float u_alpha;
uniform float u_tag_mode;
uniform sampler2D u_tag_tex;
uniform float u_glint;
uniform float u_dark_face;

out vec4 frag_color;

void main() {
    vec3 n = normalize(v_normal_view);
    if (!gl_FrontFacing) {
        n = -n;
    }
    vec3 v = normalize(v_view_dir);
    vec3 l = normalize(vec3(-0.32, 0.74, 0.58));

    vec3 col;
    if (u_tag_mode > 0.5 && v_uv_mask.z > 0.5) {
        vec3 tex_col = texture(u_tag_tex, clamp(v_uv_mask.xy, 0.0, 1.0)).rgb;
        float lum = dot(tex_col, vec3(0.299, 0.587, 0.114));
        float plate_mask = (u_dark_face < 0.5)
            ? smoothstep(0.16, 0.44, lum)
            : (1.0 - smoothstep(0.55, 0.82, lum));

        float ndl = dot(n, l);
        float wrap = clamp(ndl * 0.28 + 0.78, 0.68, 1.08);
        col = tex_col * mix(1.0, mix(0.88, 1.08, wrap), plate_mask);

        vec3 h = normalize(l + v);
        float spec = pow(max(dot(n, h), 0.0), max(u_mat_params.y, 2.0)) * u_mat_params.x * 0.44 * plate_mask;
        float fres = pow(1.0 - max(dot(n, v), 0.0), 2.6) * u_mat_params.z * 0.38 * plate_mask;
        col += vec3(spec) + u_rim_rgb * fres;

        float diag = v_uv_mask.x * 0.85 + v_uv_mask.y * 0.45;
        float glint_band = exp(-pow((diag - u_glint) * 7.2, 2.0));
        col += vec3(1.0, 0.96, 0.84) * glint_band * 0.44 * plate_mask;
        col = clamp(col, 0.0, 1.0);
    } else {
        float ndl = dot(n, l);
        float wrap = clamp(ndl * 0.48 + 0.62, 0.28, 1.16);
        col = u_base_rgb * mix(0.66, 1.14, wrap);

        vec3 h = normalize(l + v);
        float spec = pow(max(dot(n, h), 0.0), max(u_mat_params.y, 2.0)) * u_mat_params.x;
        float fres = pow(1.0 - max(dot(n, v), 0.0), 2.4) * u_mat_params.z;
        col = clamp(col + vec3(spec) + u_rim_rgb * fres, 0.0, 1.0);
    }

    float eff_a = clamp(u_alpha * u_opacity, 0.0, 1.0);
    frag_color = vec4(col * eff_a, eff_a);
}
"#;

/// Volumetric multi-layer plush fur shell vertex shader (`PlushShells`, `#version 300 es`).
///
/// Shares the exact `PART_BODY` GPU spine bend, breathing swell, torso compacting, and `YXZ` head
/// rotation uniforms as [`FUR_VERT_SRC`] while scaling normal extrusion by `u_shell_scale` and
/// forwarding CPU face-cleared `v_fluff_mask` (`a_meta.x`).
pub const PLUSH_SHELL_VERT_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec3 a_rest;
layout(location = 3) in vec2 a_meta;

uniform mat4 u_model_view;
uniform mat4 u_proj;
uniform mat3 u_normal_mat;
uniform vec4 u_bend;
uniform vec3 u_head_rot;
uniform vec3 u_torso_extra;
uniform float u_shell_scale;

out vec3 v_rest;
out vec3 v_normal_view;
out vec3 v_view_dir;
out float v_fluff_mask;
out float v_part_id;

void main() {
    v_rest = a_rest;
    v_fluff_mask = a_meta.x;
    v_part_id = a_meta.y;

    vec3 local_pos = mix(a_rest, a_pos, u_shell_scale);
    vec3 local_nrm = a_normal;

    if (a_meta.y < 0.5) {
        const float HEAD_CY = 1.56;
        const float BODY_H = 1.98;
        const float W_HEAD = 0.9446710;
        const float S_HEAD = 0.8620741;

        float x0 = local_pos.x;
        float y0 = local_pos.y;
        float z0 = local_pos.z;

        float head_w = smoothstep(1.14, 1.44, y0);
        float s_spine = smoothstep(0.14, 1.75, y0);
        float w_torso = pow(max(0.0, s_spine), 1.45);
        float w = mix(w_torso, W_HEAD, head_w);
        float sw = smoothstep(0.18, BODY_H, y0);
        float head_sink_y = HEAD_CY * (1.0 - u_bend.z * S_HEAD);
        float swell = 1.0 + u_bend.w * (1.0 - smoothstep(0.65, 1.30, y0)) * smoothstep(0.0, 0.25, y0);

        vec3 p_def = vec3(x0 * swell, y0, z0 * swell);

        float torso_t = clamp((1.14 - y0) / 1.14, 0.0, 1.0);
        if (torso_t > 0.0001) {
            float rump_w = smoothstep(0.0, 1.0, torso_t);
            float compact_w = smoothstep(0.0, 0.42, torso_t);
            float slim_mul = 1.0 - u_torso_extra.z * compact_w;
            p_def.x *= slim_mul;
            p_def.z *= (slim_mul + u_torso_extra.y * rump_w);
            p_def.y -= u_torso_extra.x * rump_w;
        }

        if (head_w > 0.001) {
            float ax = u_head_rot.x * head_w;
            float ay = u_head_rot.y * head_w;
            float az = u_head_rot.z * head_w;
            float cx = cos(ax), sx = sin(ax);
            float cy = cos(ay), sy = sin(ay);
            float cz = cos(az), sz = sin(az);
            mat3 rot = mat3(
                cy * cz + sy * sx * sz,   cx * sz,   -sy * cz + cy * sx * sz,
               -cy * sz + sy * sx * cz,   cx * cz,    sy * sz + cy * sx * cz,
                sy * cx,                 -sx,         cy * cx
            );
            vec3 rel = vec3(p_def.x, p_def.y - HEAD_CY, p_def.z);
            rel = rot * rel;
            p_def = vec3(rel.x, rel.y + HEAD_CY, rel.z);
            local_nrm = rot * local_nrm;
        }

        float torso_y = p_def.y * (1.0 - u_bend.z * sw);
        float head_rigid_y = p_def.y - HEAD_CY + head_sink_y;
        local_pos = vec3(
            p_def.x + u_bend.x * w,
            mix(torso_y, head_rigid_y, head_w),
            p_def.z + u_bend.y * w
        );
    }

    v_normal_view = normalize(u_normal_mat * local_nrm);
    vec4 mv = u_model_view * vec4(local_pos, 1.0);
    v_view_dir = normalize(-mv.xyz);
    gl_Position = u_proj * mv;
}
"#;

/// Volumetric multi-layer plush fur shell fragment shader (`PlushShells`, `#version 300 es`) with
/// drooping multi-octave 3D fur strand noise, alpha-feathered silhouette tufts, breed-matched coat
/// tinting, and premultiplied RGBA8 compositing.
pub const PLUSH_SHELL_FRAG_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

in vec3 v_rest;
in vec3 v_normal_view;
in vec3 v_view_dir;
in float v_fluff_mask;
in float v_part_id;

uniform vec3 u_fur;
uniform vec3 u_light;
uniform vec3 u_point;
uniform vec3 u_ear_outer;
uniform vec4 u_flags_b;
uniform float u_ear_outer_amt;
uniform float u_plush_amt;
uniform float u_plush_silver;
uniform float u_shell_frac;
uniform float u_opacity;

out vec4 frag_color;

float hash31(vec3 p) {
    p = fract(p * vec3(443.897, 441.423, 437.195));
    p += dot(p, p.yzx + 19.19);
    return fract((p.x + p.y) * p.z);
}

float vnoise3(vec3 p) {
    vec3 i = floor(p);
    vec3 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    float n000 = hash31(i);
    float n100 = hash31(i + vec3(1.0, 0.0, 0.0));
    float n010 = hash31(i + vec3(0.0, 1.0, 0.0));
    float n110 = hash31(i + vec3(1.0, 1.0, 0.0));
    float n001 = hash31(i + vec3(0.0, 0.0, 1.0));
    float n101 = hash31(i + vec3(1.0, 0.0, 1.0));
    float n011 = hash31(i + vec3(0.0, 1.0, 1.0));
    float n111 = hash31(i + vec3(1.0, 1.0, 1.0));
    float nx00 = mix(n000, n100, f.x);
    float nx10 = mix(n010, n110, f.x);
    float nx01 = mix(n001, n101, f.x);
    float nx11 = mix(n011, n111, f.x);
    return mix(mix(nx00, nx10, f.y), mix(nx01, nx11, f.y), f.z);
}

void main() {
    if (u_plush_amt < 0.01 || v_fluff_mask < 0.04) {
        discard;
    }

    vec3 p = v_rest;
    vec3 n = normalize(v_normal_view);
    vec3 v = normalize(v_view_dir);
    float ndv = clamp(dot(n, v), 0.0, 1.0);

    // Drooping multi-octave 3D fur strands narrowing into fine soft tips on outer shells
    vec3 sample_p = p + vec3(0.0, u_shell_frac * 0.024, 0.0);
    float clump = vnoise3(vec3(sample_p.x * 16.0, sample_p.y * 8.5, sample_p.z * 16.0));
    float strand = vnoise3(vec3(sample_p.x * 34.0, sample_p.y * 22.0, sample_p.z * 34.0));
    float density = clump * 0.58 + strand * 0.42;

    float cutoff = mix(0.28, 0.64, u_shell_frac);
    float alpha = smoothstep(cutoff - 0.14, cutoff + 0.16, density);
    alpha *= mix(0.54, 0.24, u_shell_frac) * clamp(v_fluff_mask, 0.0, 1.25) * u_plush_amt;
    float rim_boost = mix(0.60, 1.34, pow(1.0 - ndv, 1.15));
    alpha = clamp(alpha * rim_boost, 0.0, 0.76);
    if (alpha < 0.02) {
        discard;
    }

    vec3 col = u_fur;
    bool is_ear = v_part_id > 0.5;
    float points = u_flags_b.y;
    if (is_ear) {
        float ear_y = smoothstep(0.01, 0.16, abs(p.y));
        col = mix(col, u_point, ear_y * points);
        col = mix(col, u_ear_outer, u_ear_outer_amt * ear_y);
    } else if (points > 0.01) {
        vec3 hp = vec3(p.x / 0.62, (p.y - 1.56) / 0.44, p.z / 0.50);
        float head_zone = smoothstep(1.22, 1.42, p.y);
        float mask_dist = length((hp.xy - vec2(0.0, 0.08)) / vec2(0.95, 0.86));
        float face_pt = (1.0 - smoothstep(0.62, 1.04, mask_dist))
            * smoothstep(-0.35, 0.05, hp.y)
            * smoothstep(-0.08, 0.25, hp.z)
            * head_zone;
        col = mix(col, u_point, face_pt * points);
    }

    float key_lit = dot(n, vec3(-0.2785, 0.7361, 0.6167));
    float wrap = key_lit * 0.5 + 0.5;
    col *= mix(0.85, 1.10, smoothstep(0.12, 0.92, wrap));
    col *= mix(0.94, 1.18, u_shell_frac);
    col += vec3(0.064, 0.074, 0.092) * u_shell_frac * (0.45 + 0.55 * (1.0 - ndv)) * u_plush_silver * u_plush_amt;
    col = clamp(col, 0.0, 1.0);

    float eff_a = clamp(alpha * u_opacity, 0.0, 1.0);
    frag_color = vec4(col * eff_a, eff_a);
}
"#;

/// Batched vertex-colored 3D desk peripherals & visiting `CompanionProp` vertex shader (`#version 300 es`).
///
/// Consumes world-space `a_pos`, world-space unit `a_normal`, linear/sRGB `a_color` (`rgba`),
/// and `a_mat` (`x = spec_strength`, `y = emissive_glow`).
pub const PROP_VERT_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec4 a_color;
layout(location = 3) in vec2 a_mat;

uniform mat4 u_view;
uniform mat4 u_proj;
uniform mat3 u_normal_mat;

out vec3 v_normal_view;
out vec3 v_view_dir;
out vec4 v_color;
out vec2 v_mat;

void main() {
    vec4 mv = u_view * vec4(a_pos, 1.0);
    v_normal_view = normalize(u_normal_mat * a_normal);
    v_view_dir = normalize(-mv.xyz);
    v_color = a_color;
    v_mat = a_mat;
    gl_Position = u_proj * mv;
}
"#;

/// Batched vertex-colored 3D desk peripherals & visiting `CompanionProp` fragment shader (`#version 300 es`).
///
/// Combines analytical studio key/fill wrap-diffuse shading, satin/anodized specular highlights,
/// subtle Fresnel edge sheen, live pressed-key / click `emissive_glow`, and premultiplied RGBA8 output.
pub const PROP_FRAG_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

in vec3 v_normal_view;
in vec3 v_view_dir;
in vec4 v_color;
in vec2 v_mat;

uniform float u_opacity;

out vec4 frag_color;

void main() {
    vec3 n = normalize(v_normal_view);
    vec3 v = normalize(v_view_dir);
    vec3 key_dir = normalize(vec3(-0.30, 0.76, 0.57));
    vec3 fill_dir = normalize(vec3(0.72, 0.34, 0.60));

    float ndl = dot(n, key_dir);
    float fill = max(dot(n, fill_dir), 0.0) * 0.14;
    float wrap = clamp(ndl * 0.46 + 0.62 + fill, 0.30, 1.14);
    vec3 lit = v_color.rgb * mix(0.68, 1.12, wrap);

    float spec_strength = max(v_mat.x, 0.0);
    if (spec_strength > 0.001) {
        vec3 h = normalize(key_dir + v);
        float spec = pow(max(dot(n, h), 0.0), 28.0) * spec_strength;
        float fres = pow(1.0 - max(dot(n, v), 0.0), 2.5) * (spec_strength * 0.45);
        lit += vec3(spec) + mix(v_color.rgb, vec3(1.0), 0.55) * fres;
    }

    float glow = clamp(v_mat.y, 0.0, 1.0);
    if (glow > 0.001) {
        vec3 emissive = min(v_color.rgb * 1.16 + vec3(0.10, 0.08, 0.03), vec3(1.0));
        lit = mix(lit, emissive, glow * 0.85);
    }

    vec3 col = clamp(lit, 0.0, 1.0);
    float eff_a = clamp(v_color.a * u_opacity, 0.0, 1.0);
    frag_color = vec4(col * eff_a, eff_a);
}
"#;

/// Full-screen triangle vertex shader for the on-demand premultiplied **Overlay Quad** (ADR 0010).
pub const OVERLAY_VERT_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

out vec2 v_uv;

void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1) ? 3.0 : -1.0,
        (gl_VertexID == 2) ? 3.0 : -1.0
    );
    // tiny-skia row 0 is the top of the surface (uv.y = 0 at NDC y = +1)
    v_uv = vec2((pos.x + 1.0) * 0.5, (1.0 - pos.y) * 0.5);
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

/// Premultiplied RGBA8 **Overlay Quad** fragment shader (`#version 300 es`).
pub const OVERLAY_FRAG_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

in vec2 v_uv;
uniform sampler2D u_overlay_tex;

out vec4 frag_color;

void main() {
    frag_color = texture(u_overlay_tex, v_uv);
}
"#;

/// Rigid `.glb` 3D accessory vertex shader (`#version 300 es`, ADR 0010).
pub const GLB_VERT_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec2 a_uv;
layout(location = 3) in vec4 a_color;

uniform mat4 u_model_view;
uniform mat4 u_proj;
uniform mat3 u_normal_mat;

out vec3 v_normal_view;
out vec3 v_view_dir;
out vec2 v_uv;
out vec4 v_color;

void main() {
    vec4 mv = u_model_view * vec4(a_pos, 1.0);
    v_normal_view = normalize(u_normal_mat * a_normal);
    v_view_dir = normalize(-mv.xyz);
    v_uv = a_uv;
    v_color = a_color;
    gl_Position = u_proj * mv;
}
"#;

/// Rigid `.glb` 3D accessory fragment shader (`#version 300 es`, ADR 0010) with linear-space
/// `baseColorTexture` (`GL_SRGB8_ALPHA8`) + vertex `COLOR_0` + slot tint, Trowbridge-Reitz GGX
/// `metallic` / `roughness` specular & Schlick Fresnel (`metallicRoughnessTexture` `.g` roughness,
/// `.b` metallic) with studio softbox reflection fill, additive `emissiveFactor * emissiveTexture`,
/// `MASK` alpha cutoff, double-sided normals, linear-to-sRGB output encoding, and premultiplied alpha.
pub const GLB_FRAG_SRC: &str = r#"#version 300 es
precision highp float;
precision highp int;

in vec3 v_normal_view;
in vec3 v_view_dir;
in vec2 v_uv;
in vec4 v_color;

uniform vec4 u_base_color;
uniform float u_has_tex;
uniform sampler2D u_base_tex;
uniform vec2 u_mr_factors;
uniform float u_has_mr_tex;
uniform sampler2D u_mr_tex;
uniform vec3 u_emissive_factor;
uniform float u_has_emissive_tex;
uniform sampler2D u_emissive_tex;
uniform float u_alpha_cutoff;
uniform float u_unlit;
uniform float u_opacity;

out vec4 frag_color;

vec3 linear_to_srgb(vec3 lin) {
    vec3 c = max(lin, vec3(0.0));
    vec3 lo = c * 12.92;
    vec3 hi = 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055;
    return mix(lo, hi, step(vec3(0.0031308), c));
}

void main() {
    vec4 tex_col = (u_has_tex > 0.5) ? texture(u_base_tex, v_uv) : vec4(1.0);
    vec4 base = clamp(tex_col * v_color * u_base_color, 0.0, 1.0);

    if (u_alpha_cutoff > 0.0 && base.a < u_alpha_cutoff) {
        discard;
    }
    if (base.a < 0.004) {
        discard;
    }

    vec3 lin_col = base.rgb;
    if (u_unlit < 0.5) {
        vec3 n = normalize(v_normal_view);
        if (!gl_FrontFacing) {
            n = -n;
        }
        vec3 v = normalize(v_view_dir);
        float ndv = clamp(dot(n, v), 0.001, 1.0);

        float metallic = u_mr_factors.x;
        float roughness = u_mr_factors.y;
        if (u_has_mr_tex > 0.5) {
            vec4 mr_sample = texture(u_mr_tex, v_uv);
            roughness *= mr_sample.g;
            metallic *= mr_sample.b;
        }
        metallic = clamp(metallic, 0.0, 1.0);
        roughness = clamp(roughness, 0.04, 1.0);

        vec3 key_dir = normalize(vec3(-0.30, 0.74, 0.60));
        vec3 fill_dir = normalize(vec3(0.75, 0.31, 0.58));

        float ndl = dot(n, key_dir);
        float wrap = clamp(ndl * 0.46 + 0.64, 0.30, 1.12);
        float fill = max(dot(n, fill_dir), 0.0) * 0.16;
        float studio_diff = mix(0.48, 1.14, wrap) + fill;

        vec3 f0 = mix(vec3(0.04), base.rgb, metallic);
        vec3 diffuse = base.rgb * (1.0 - metallic) * studio_diff;

        // Trowbridge-Reitz GGX normal distribution + Schlick-GGX geometry + Schlick Fresnel
        vec3 h = normalize(key_dir + v);
        float ndh = clamp(dot(n, h), 0.0, 1.0);
        float ndl_pos = clamp(ndl, 0.0, 1.0);
        float vdh = clamp(dot(v, h), 0.0, 1.0);

        float alpha_r = roughness * roughness;
        float a2 = max(alpha_r * alpha_r, 0.0002);
        float denom = ndh * ndh * (a2 - 1.0) + 1.0;
        float d_ggx = min(a2 / max(3.14159265 * denom * denom, 1e-4), 24.0);
        float k_vis = (roughness + 1.0) * (roughness + 1.0) * 0.125;
        float g1_l = ndl_pos / max(ndl_pos * (1.0 - k_vis) + k_vis, 1e-3);
        float g1_v = ndv / max(ndv * (1.0 - k_vis) + k_vis, 1e-3);
        vec3 f_schlick = f0 + (vec3(1.0) - f0) * pow(1.0 - vdh, 5.0);
        vec3 spec_brdf = (d_ggx * g1_l * g1_v) * f_schlick / max(4.0 * ndl_pos * ndv, 0.05);
        vec3 key_spec = spec_brdf * ndl_pos * 1.35;

        // Analytical studio softbox reflection & grazing Fresnel sheen so metals stay bright without IBL
        vec3 f_env = f0 + (max(vec3(1.0 - roughness), f0) - f0) * pow(1.0 - ndv, 5.0);
        vec3 r_dir = reflect(-v, n);
        float sky_w = smoothstep(-0.45, 0.85, r_dir.y);
        float env_lobe = (mix(0.46, 0.94, sky_w)
            + (max(dot(r_dir, key_dir), 0.0) * 0.28 + max(dot(r_dir, fill_dir), 0.0) * 0.16)
                * (1.0 - 0.55 * roughness))
            * (0.82 + 0.24 * wrap);
        vec3 studio_ibl = mix(f_env * 0.30, f_env * env_lobe * mix(1.02, 0.84, roughness), metallic);

        vec3 emissive = u_emissive_factor;
        if (u_has_emissive_tex > 0.5) {
            emissive *= texture(u_emissive_tex, v_uv).rgb;
        }

        lin_col = diffuse + studio_ibl + key_spec + max(emissive, vec3(0.0));
    }

    vec3 srgb_col = clamp(linear_to_srgb(lin_col), 0.0, 1.0);
    float eff_a = clamp(base.a * u_opacity, 0.0, 1.0);
    frag_color = vec4(srgb_col * eff_a, eff_a);
}
"#;
