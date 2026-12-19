struct Scene {
    projection: mat4x4f,
    eye: vec4f,
    drag: vec4f,
    squares: array<vec4u,64>,
}
@group(0) @binding(0) var<uniform> scene: Scene;

struct Point {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) local: vec3f,
    @location(3) @interpolate(flat) material: u32,
    @location(4) @interpolate(flat) piece: u32,
}

@vertex
fn project(@location(0) p: vec3f, @location(1) n: vec3f, @location(2) material: u32,
           @builtin(instance_index) instance: u32) -> Point {
    let index = (instance + 1u) / 2u;
    let reflected = instance > 0u && instance % 2u == 0u;
    var world = p;
    var normal = n;
    var piece = 0u;
    if index > 0u {
        let i = index - 1u;
        piece = scene.squares[i].x;
        let s = select(1., -1., (piece > 6u) != (scene.eye.w > 0.));
        let rotation = vec3f(s,1.,s);
        normal *= rotation;
        let base = vec3f(f32(i%8u)-3.5, 0., 3.5-f32(i/8u));
        world = p*rotation + select(base,scene.drag.xyz,index==u32(scene.drag.w));
    } else if material == 4u && scene.eye.w > 0. {
        if p.z > 4. { world.x -= 2.*(floor(p.x)+0.5); }
        else { world.z -= 2.*(floor(p.z)+0.5); }
    }
    if reflected { world.y = -world.y; }
    var clip = select(scene.projection*vec4f(world,1.),vec4f(p.x,-p.z,0.999,1.),material==0u);
    // Reflections lie behind the pieces and in front of the playing surface.
    if material == 1u { clip.z = 0.98 * clip.w; }
    // Keep the lifted piece visible over a capture.
    if !reflected && index>0u && index==u32(scene.drag.w) { clip.z *= 0.5; }
    return Point(clip,world,normal,p,material,piece);
}

fn hash(p: vec2f) -> f32 {
    var q = fract(p.xyx*vec3f(0.1031,0.1030,0.0973));
    q += dot(q,q.yzx+33.33);
    return fract((q.x+q.y)*q.z);
}

fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    let u = smoothstep(vec2f(0.),vec2f(1.),fract(p));
    return mix(mix(hash(i),hash(i+vec2f(1.,0.)),u.x),
               mix(hash(i+vec2f(0.,1.)),hash(i+1.),u.x),u.y)-0.5;
}

fn grain(p: vec2f) -> f32 {
    return noise(p*vec2f(3.,21.))*0.66 + noise(p*vec2f(9.,55.))*0.56
        + noise(p*95.)*0.36;
}

fn surface(p: vec3f, material: u32) -> vec3f {
    let pos = vec2f(4.+p.x,4.-p.z);
    if material == 4u {return vec3f(0.628,0.52,0.405);}
    if material == 2u {
        let uv = select(p.xz,p.zx,abs(p.x)>abs(p.z));
        let stripe = abs(uv.y);
        let rings = noise(vec2f(0.,stripe*97.))*0.085 + noise(vec2f(0.,stripe*24.))*0.065;
        let wood = vec3f(0.499,0.37,0.24)+rings+grain(uv)*0.049;
        return wood*select(0.28,1.,p.y >= -0.001);
    }
    let id = vec2u(clamp(pos,vec2f(0.),vec2f(7.999)));
    let data = scene.squares[id.x+8u*id.y];
    let dark = (id.x+id.y)%2u == 0u;
    var wood: vec3f;
    if dark {
        wood = vec3f(0.32,0.18,0.16)+grain(pos.yx)*vec3f(0.092,0.042,0.029);
    } else {
        let uv = fract(pos);
        let wave = 0.012*noise(uv*14.);
        let curl = noise(uv*vec2f(4.,6.));
        let figure = grain(uv+vec2f(0.,wave))*0.72+0.65*curl
            + 0.29*sin(uv.x*34.+uv.y*26.+curl*6.)*smoothstep(0.15,0.65,uv.y);
        wood = vec3f(0.686,0.57,0.413)+figure*vec3f(0.166,0.219,0.206);
    }
    let cell = abs(fract(pos)-0.5);
    if data.w>0u { wood = mix(wood,vec3f(1.,0.72,0.15),0.38); }
    if data.y>0u { wood = mix(wood,vec3f(1.,0.79,0.21),0.68); }
    if data.x > 0u && id.x + 8u*id.y + 1u != u32(scene.drag.w) {
        let radius = array(0.30,0.35,0.335,0.33,0.41,0.42)[(data.x-1u)%6u];
        wood *= 0.84 + 0.16*smoothstep(radius-0.01,radius+0.045,length(cell));
    }
    if data.z > 0u {
        let hover = data.z == 2u;
        let radius = select(0.34,0.50,data.x > 0u || hover);
        let shadow = 1. - smoothstep(radius-0.25,radius,length(cell));
        wood *= 1. - select(0.34,0.48,hover)*shadow;
    }
    return wood;
}

@fragment
fn shade(v: Point) -> @location(0) vec4f {
    let p = v.world;
    let n = normalize(v.normal);
    var color: vec3f;
    if v.material == 0u {
        let horizon = -0.035+0.145*p.x*p.x;
        color = vec3f(select(0.252,0.275-0.295*p.z,-p.z>horizon));
    } else if v.piece == 0u {
        color = surface(p,v.material);
    } else {
        let dark = v.piece > 6u;
        let ray = scene.eye.xyz - p;
        let view = normalize(select(ray, vec3f(ray.x,-ray.y,ray.z), p.y < 0.));
        let key = normalize(vec3f(-0.30,1.,0.015));
        let diffuse = max(dot(n,key),0.);
        let gloss = max(dot(n,normalize(key+view)),0.);
        let bounce = max(dot(reflect(-view,n),normalize(vec3f(-0.49,-0.27,0.83))),0.);
        let g = grain(vec2f(v.local.x, v.local.y-0.7*v.local.z)*1.7)
            + noise(v.local.xz*83.)*0.82;
        let ambient = select(vec3f(0.196,0.147,0.082),vec3f(0.039,0.019,0.012),dark);
        let wood = select(vec3f(0.439,0.323,0.183),vec3f(0.096,0.051,0.035),dark);
        color = (ambient + wood*diffuse)*(1.+0.20*g);
        color += vec3f(1.,0.95,0.90)*select(0.14,0.36,dark)*pow(gloss,select(22.,12.,dark));
        color += vec3f(1.,0.83,0.56)*select(0.09,0.024,dark)*pow(bounce,19.);
        let rim = pow(1.-saturate(dot(n,view)),4.);
        color += vec3f(1.,0.86,0.68)*select(0.13,0.026,dark)*rim;
        if v.material == 6u { color = ambient; }
        if p.y < 0. {
            let hit = p - ray*(p.y/ray.y);
            if any(abs(hit.xz) > vec2f(4.)) { discard; }
            let board = surface(hit,1u);
            color = mix(board,color,0.25*(1.-0.45*max(-n.y,0.)));
        }
    }
    return vec4f(color,1.);
}

struct Pixel {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn screen(@builtin(vertex_index) i: u32) -> Pixel {
    let uv = vec2f(f32((i<<1u)&2u),f32(i&2u));
    return Pixel(vec4f(uv*vec2f(2.,-2.)+vec2f(-1.,1.),0.,1.),uv);
}

@group(0) @binding(0) var image: texture_2d<f32>;

@fragment
fn display_web(pixel: Pixel) -> @location(0) vec4f {
    return textureLoad(image,vec2i(pixel.uv*vec2f(textureDimensions(image))),0);
}

@fragment
fn display(pixel: Pixel) -> @location(0) vec4f {
    let c = textureLoad(image,vec2i(pixel.uv*vec2f(textureDimensions(image))),0);
    return vec4f(pow(c.rgb, vec3f(2.2)), 1.);
}
