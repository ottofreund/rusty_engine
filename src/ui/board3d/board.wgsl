struct Scene {
    projection: mat4x4f,
    eye: vec4f,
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
           @builtin(instance_index) index: u32) -> Point {
    var world = p;
    var normal = n;
    var piece = 0u;
    if index > 0u {
        let i = index - 1u;
        piece = scene.squares[i].x;
        let s = select(1., -1., (piece > 6u) != (scene.eye.w > 0.));
        let rotation = vec3f(s,1.,s);
        normal *= rotation;
        world = p*rotation + vec3f(f32(i%8u)-3.5, 0., 3.5-f32(i/8u));
    } else if material == 4u && scene.eye.w > 0. {
        if p.z > 4. { world.x -= 2.*(floor(p.x)+0.5); }
        else { world.z -= 2.*(floor(p.z)+0.5); }
    }
    return Point(scene.projection*vec4f(world,1.),world,normal,p,material,piece);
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
    let warp = noise(p*vec2f(1.3,3.8))*0.072 + noise(p*7.)*0.017;
    let q = vec2f(p.x,p.y+warp);
    return noise(q*vec2f(1.6,13.))*0.66 + noise(q*vec2f(4.,47.))*0.49
        + noise(q*vec2f(10.,90.))*0.27 + noise(p*94.)*0.17;
}

fn shadow(pos: vec2f, view: vec3f) -> f32 {
    let mirror = vec2f(view.x,-view.z)/view.y;
    let cell = vec2i(floor(pos));
    var light = 1.;
    for(var y=-1; y<=1; y++) {
        for(var x=-1; x<=1; x++) {
            let i = cell+vec2i(x,y);
            if any(i<vec2i(0)) || any(i>=vec2i(8)) { continue; }
            let piece = scene.squares[i.x+i.y*8].x;
            if piece == 0u { continue; }
            let kind = (piece-1u)%6u;
            let h = array(0.93,1.3,1.32,1.1,1.49,1.59)[kind];
            let delta = pos-vec2f(i)-0.5;
            let radius = 0.21+h*0.113;
            let d = length(delta);
            let dir = vec2f(0.42,-0.36)*h;
            let t = clamp(dot(delta,dir)/dot(dir,dir),0.,1.);
            let side = length(delta-t*dir);
            let depth = clamp(dot(delta,mirror)/max(0.001,dot(mirror,mirror)),0.,h);
            let reflection = length(delta-depth*mirror);
            let strength = select(0.094,-0.165,piece>6u);
            light += strength*(1.-smoothstep(0.07,0.325,reflection))*(1.-smoothstep(0.8,1.36,d));
            let contact = 1.-smoothstep(radius*0.83,radius+0.12,d);
            light *= (1.-0.68*contact)*(1.-0.25*exp(-4.2*d*d))
                *(1.-(0.58-0.29*t)*(1.-smoothstep(0.05,0.43+0.19*t,side)));
        }
    }
    return light;
}

fn surface(p: vec3f, material: u32) -> vec3f {
    let pos = vec2f(4.+p.x,4.-p.z);
    if material == 0u {
        let d = abs(p.xz-vec2f(0.13,0.14))-4.51;
        let edge = length(max(d,vec2f(0.)));
        let falloff = exp(-0.02*dot(p.xz,p.xz));
        let backdrop = mix(vec3f(0.109,0.112,0.125),vec3f(0.532,0.524,0.515),
            clamp(0.43-0.082*p.z+0.26*falloff,0.,1.));
        return (backdrop+noise(p.xz*105.)*0.023)*(1.-0.69*exp(-4.1*edge));
    }
    if material == 4u {return vec3f(0.98,0.814,0.584);}
    if material == 3u {return vec3f(0.84,0.62,0.338);}
    if material == 6u {return vec3f(0.155,0.072,0.042);}
    if material == 2u {
        let uv = select(p.xz,p.zx,abs(p.x)>abs(p.z));
        let wood = vec3f(0.518,0.305,0.167)+grain(uv*vec2f(0.62,1.))*vec3f(0.203,0.163,0.116);
        return wood*select(0.65,1.,p.y > -0.07);
    }
    let id = vec2u(clamp(pos,vec2f(0.),vec2f(7.999)));
    let data = scene.squares[id.x+8u*id.y];
    let dark = (id.x+id.y)%2u == 0u;
    var uv = pos+hash(vec2f(id))*21.;
    if !dark {uv.y += noise(uv*vec2f(3.2,5.1))*0.149 + noise(uv*8.)*0.036;}
    var wood = select(vec3f(0.868,0.702,0.493),vec3f(0.445,0.205,0.151),dark);
    wood += grain(uv)*select(vec3f(0.213,0.233,0.209),vec3f(0.158,0.108,0.08),dark);
    let cell = abs(fract(pos)-0.5);
    let edge = max(cell.x,cell.y);
    wood *= 1.-0.16*smoothstep(0.485,0.5,edge);
    if data.w>0u { wood = mix(wood,vec3f(1.,0.72,0.15),0.38); }
    if data.y>0u { wood = mix(wood,vec3f(1.,0.79,0.21),0.68); }
    wood *= shadow(pos,normalize(scene.eye.xyz-p));
    if data.z>0u {
        let d = select(length(cell)-0.123,abs(length(cell)-0.438)-0.036,data.x>0u);
        wood = mix(wood,vec3f(0.112,0.258,0.199),0.85*(1.-smoothstep(0.,0.024,d)));
        wood = mix(wood,vec3f(0.595,0.928,0.71),1.-smoothstep(-0.034,-0.006,d));
    }
    return wood;
}

@fragment
fn shade(v: Point) -> @location(0) vec4f {
    let p = v.world;
    let n = normalize(v.normal);
    let view = normalize(scene.eye.xyz-p);
    let key = normalize(vec3f(-0.53,1.,-0.45));
    let diffuse = max(dot(key,n),0.);
    var color: vec3f;
    if v.piece == 0u {
        color = surface(p,v.material);
        if v.material != 0u {
            color *= (0.636+0.5*diffuse)*(1.-0.013*p.x-0.017*p.z);
            color += vec3f(1.,0.874,0.74)*0.082*pow(max(dot(n,normalize(key+view)),0.),36.);
        }
    } else {
        let dark = v.piece>6u;
        let g = grain(vec2f(p.y,p.x+0.32*p.z)*1.27);
        var base = select(vec3f(0.908,0.69,0.418),vec3f(0.19,0.125,0.099),dark);
        base *= 1.+0.184*g;
        if v.material == 6u {base *= 0.19;}
        if v.material == 7u {
            let cut = v.local.x-0.704*(v.local.y-1.024)+0.032;
            if abs(cut)<0.029 && v.local.y>1.024 {base *= 0.13;}
        }
        let bounce = max(dot(n,normalize(vec3f(0.84,0.16,0.7))),0.);
        var ao = (0.62+0.38*smoothstep(0.,0.29,p.y))*(0.78+0.22*n.y);
        let kind = (v.piece-1u)%6u;
        let neck = array(0.544,0.33,0.822,0.85,0.96,1.008)[kind];
        ao *= 1.-0.316*exp(-abs(p.y-neck)*14.);
        if kind == 5u && p.y>1.35 && p.y<1.42 {ao *= 0.59;}
        if kind == 5u && p.y>=1.42 {ao *= select(0.326,1.91,dark);}
        if kind == 4u && p.y>1.22 && length(v.local.xz)<0.214 {ao *= 0.72;}
        color = base*(0.483+0.66*diffuse+0.286*bounce)*ao;
        let reflectDir = reflect(-view,n);
        let strip = pow(max(dot(reflectDir,normalize(vec3f(-0.91,0.38,0.06))),0.),14.);
        let rim = pow(max(dot(reflectDir,normalize(vec3f(0.77,0.47,-0.41))),0.),18.);
        let gloss = pow(max(dot(n,normalize(view+key)),0.),55.);
        color += vec3f(1.,0.9,0.778)*(0.323*gloss+0.312*strip+0.33*rim)*ao;
        color += vec3f(0.24,0.216,0.194)*pow(1.-clamp(dot(view,n),0.,1.),3.);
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
