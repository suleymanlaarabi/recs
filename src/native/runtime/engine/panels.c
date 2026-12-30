// Panels in the world that show a canvas.

typedef struct { eng_vec center; float pad; eng_vec right; float pad2; eng_vec down; float pad3; } eng_screen_rect;

static float eng_dot3(eng_vec a, eng_vec b)
{
    return a.x*b.x + a.y*b.y + a.z*b.z;
}

static eng_vec eng_mul3(eng_vec v, float s)
{
    return (eng_vec){v.x*s,v.y*s,v.z*s};
}

static eng_vec eng_sub3(eng_vec a, eng_vec b)
{
    return (eng_vec){a.x-b.x,a.y-b.y,a.z-b.z};
}

// Local axes seen from outside. Both the shader and pointer use this basis.
static bool eng_panel_rect(const eng_panel *panel, const eng_view *v, const eng_frustum *frustum,
                           float width, float height, eng_screen_rect *out)
{
    if (!(panel->layers & v->rect.layers)) return false;
    eng_pose p = panel->pose;
    float m[16];
    eng_rotation_matrix(p.rotation,m);
    eng_vec axes[3] = {{m[0],m[1],m[2]}, {m[4],m[5],m[6]}, {m[8],m[9],m[10]}};
    float size[] = {p.scale.x,p.scale.y,p.scale.z};
    if (!size[0] || !size[1] || !size[2]) return false;
    unsigned axis = (panel->face/2+2)%3;
    float sign = panel->face%2 ? -1 : 1;
    eng_vec normal = eng_mul3(axes[axis], sign*size[axis]);
    eng_vec center = eng_sub3(p.position,eng_mul3(normal,-0.5f));
    if (eng_dot3(normal,eng_sub3(v->transform.position,center)) <= 0) return false;
    unsigned u = axis == 0 ? 2 : 0, t = axis == 1 ? 2 : 1;
    float fit = fminf(fabsf(size[u])/width,fabsf(size[t])/height);
    float right = (axis == 0 ? -sign : axis == 1 ? 1 : sign)*copysignf(width*fit,size[u]);
    float down = (axis == 1 ? sign : -1)*copysignf(height*fit,size[t]);
    *out = (eng_screen_rect){.center=center,.right=eng_mul3(axes[u],right),.down=eng_mul3(axes[t],down)};
    return eng_visible_depth(frustum,center.x,center.y,center.z,0.5f*hypotf(right,down)) >= 0;
}

static void eng_draw_panels(const eng_view *view, bool glow)
{
    if (!eng_panel_count) return;
    const eng_frustum frustum = eng_view_frustum(view);
    bool bound = false;
    for (size_t i = 0; i < eng_panel_count; i++) {
        const eng_panel *p = eng_panels+i;
        eng_target *w = eng_find_target(p->camera);
        eng_screen_rect rect;
        if (!w || !w->canvas || w->rendering || !eng_panel_rect(p,view,&frustum,w->width,w->height,&rect)) continue;
        if (!bound) {
            eng_bind_pipeline(glow ? ENG_PANEL_GLOW : ENG_PANEL,false,false);
            gpu_uniform(GPU_VIEW,&view->uniforms,sizeof(view->uniforms));
            bound = true;
        }
        gpu_uniform(GPU_BATCH,&rect,sizeof(rect));
        gpu_bind_image(GPU_TEXTURE,w->canvas);
        gpu_draw(6,1);
    }
}

typedef struct { uint32_t x,y,w,h; } eng_rect;
static eng_rect eng_fit(eng_target *canvas, uint32_t x, uint32_t y, uint32_t w, uint32_t h)
{
    float scale = fminf((float)w/canvas->width,(float)h/canvas->height);
    uint32_t width = lroundf(canvas->width*scale), height = lroundf(canvas->height*scale);
    return (eng_rect){x+(w-width)/2,y+(h-height)/2,width,height};
}
