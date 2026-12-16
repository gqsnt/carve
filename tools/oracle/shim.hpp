#pragma once
// Engine services consumed by the staged CGameMovement code. This adapter
// intentionally has no dependency on Carve, its traces, or its test outputs.
#include <algorithm>
#include <cassert>
#include <cmath>
#include <cstddef>
#ifdef CARVE_SDK_INTEL
#include <immintrin.h>
#endif
#include "in_buttons.h"

#define CLIENT_DLL
#define CSTRIKE_DLL
#ifdef CARVE_SDK_INTEL
#define PLATFORM_INTEL
#else
#define FASTCALL
#endif
#define FORCEINLINE inline
#define VPROF(...)
#define DevMsg(...)
#define CheckV(...)
#define DiffPrint(...)
#define Assert(x) assert(x)
#define IS_NAN(x) std::isnan(x)
#define MIN(x,y) std::min<float>(x,y)
#define MAX(x,y) std::max<float>(x,y)
#define VEC_DUCK_HULL_MIN_SCALED(p) Vector(-16,-16,0)
#define VEC_HULL_MIN_SCALED(p) Vector(-16,-16,0)
#define VEC_OBS_HULL_MIN_SCALED(p) Vector()
#define VEC_OBS_HULL_MAX_SCALED(p) Vector()
#define VEC_VIEW_SCALED(p) Vector(0,0,64)
#ifdef CARVE_MOM_BODY
// These inputs are from the hull and view offset in the supplied POVs.
#define VEC_HULL_MAX_SCALED(p) Vector(16,16,62)
#define VEC_DUCK_HULL_MAX_SCALED(p) Vector(16,16,45)
#define VEC_DUCK_VIEW_SCALED(p) Vector(0,0,47)
#else
#define VEC_HULL_MAX_SCALED(p) Vector(16,16,72)
#define VEC_DUCK_HULL_MAX_SCALED(p) Vector(16,16,54)
#define VEC_DUCK_VIEW_SCALED(p) Vector(0,0,46)
#endif
#define VEC_DEAD_VIEWHEIGHT_SCALED(p) Vector()
#define PLAYER_MAX_SAFE_FALL_SPEED 580
#define GAMEMOVEMENT_DUCK_TIME 1000.0f
#define GAMEMOVEMENT_JUMP_TIME 510.0f
#define GAMEMOVEMENT_JUMP_HEIGHT 21.0f
#define GAMEMOVEMENT_TIME_TO_UNDUCK 200.0f
#define GAMEMOVEMENT_TIME_TO_UNDUCK_INV 800.0f
#define TIME_TO_DUCK 0.4
#define TIME_TO_UNDUCK 0.2
#define WATERJUMP_HEIGHT 8
#define DIST_EPSILON (0.03125)
#define COORD_RESOLUTION (1.0/32)
#define MAX_CLIP_PLANES 5
#define MAX_CLIMB_SPEED 200
using std::clamp;
using std::sqrt;
using std::fabs;

struct Vector {
    float x=0, y=0, z=0;
    Vector()=default;
    Vector(float a,float b,float c):x(a),y(b),z(c) {}
    void Init(float a=0,float b=0,float c=0) { *this={a,b,c}; }
    float& operator[](int i) {return i==0?x:i==1?y:z;}
    float operator[](int i) const {return i==0?x:i==1?y:z;}
    bool operator==(const Vector&) const=default;
    Vector operator+(Vector b) const { return {x+b.x,y+b.y,z+b.z}; }
    Vector operator-(Vector b) const { return {x-b.x,y-b.y,z-b.z}; }
    Vector operator-() const { return {-x,-y,-z}; }
    Vector operator*(float f) const {return {x*f,y*f,z*f};}
    Vector& operator+=(Vector b) {return *this=*this+b;}
    Vector& operator-=(Vector b) {return *this=*this-b;}
    Vector& operator*=(float s) {return *this=*this*s;}
    Vector& operator/=(float s) {return *this=*this*(1.f/s);}
    void Negate(){*this=-*this;}
    float Dot(Vector b) const {return x*b.x+y*b.y+z*b.z;}
    float LengthSqr() const {return Dot(*this);}
    float Length() const {return sqrt(LengthSqr());}
    float Length2D() const {return sqrt(x*x+y*y);}
    float NormalizeInPlace();
};
using QAngle=Vector;
#include "normalize.inc"
#ifndef CARVE_SDK_INTEL
// The unmodified non-Intel SDK path calls the engine's math function.
// The portable policy rounds the square root before division.
inline float (*pfVectorNormalize)(Vector&) = [](Vector& v) {
    const float squared = v.LengthSqr() + 1.0e-10f;
    const float scale = 1.0f / std::sqrt(squared);
    v *= scale;
    return squared * scale;
};
#endif
inline float Vector::NormalizeInPlace(){return VectorNormalize(*this);}
inline Vector operator*(float s,Vector a){return a*s;}
inline void VectorScale(Vector v,float s,Vector& o){o=v*s;}
inline void VectorCopy(Vector a,Vector& b){b=a;}
inline void VectorAdd(Vector a,Vector b,Vector& o){o=a+b;}
inline void VectorSubtract(Vector a,Vector b,Vector& o){o=a-b;}
inline void VectorMA(Vector a,float s,Vector b,Vector& o){o=a+b*s;}
inline void VectorClear(Vector& a){a={};}
inline float VectorLength(Vector a){return a.Length();}
inline float DotProduct(Vector a,Vector b){return a.Dot(b);}
inline void CrossProduct(Vector a,Vector b,Vector& o){
    o={a.y*b.z-a.z*b.y,a.z*b.x-a.x*b.z,a.x*b.y-a.y*b.x};
}
inline void AngleVectors(Vector a,Vector* f,Vector* r=nullptr,Vector* u=nullptr){
    constexpr float rad=3.14159265358979323846f/180.f;
#ifdef CARVE_SDK_INTEL
    float sy=sinf(a.y*rad), cy=cosf(a.y*rad), sp=sinf(a.x*rad), cp=cosf(a.x*rad);
#else
    // Independent host libm, f32 radians, round the f64 pair once.
    double y = a.y*rad, p = a.x*rad;
    float sy=std::sin(y), cy=std::cos(y), sp=std::sin(p), cp=std::cos(p);
#endif
    *f={cp*cy,cp*sy,-sp};
    if(r) *r={sy,-cy,0};
    if(u) *u={sp*cy,sp*sy,cp};
}
inline float SimpleSpline(float v) {return 3*(v*v)-2*(v*v)*v;}
inline const Vector vec3_origin;
constexpr bool g_bMovementOptimizations=true;
constexpr bool IsX360(){return false;}
enum { PITCH,YAW,ROLL };
enum { MOVETYPE_NONE,MOVETYPE_WALK,MOVETYPE_LADDER,MOVETYPE_NOCLIP,MOVETYPE_ISOMETRIC,
       MOVETYPE_OBSERVER,MOVETYPE_FLY,MOVETYPE_FLYGRAVITY };
enum { WL_NotInWater, WL_Feet, WL_Waist, WL_Eyes };
constexpr int FL_DUCKING=2, FL_WATERJUMP=4, FL_ONTRAIN=8, FL_FROZEN=16;
constexpr int MASK_PLAYERSOLID=1, MASK_CURRENT=0, MASK_WATER=48, CONTENTS_SOLID=1,
    CONTENTS_WATER=32, CONTENTS_SLIME=16, CONTENTS_EMPTY=0, CONTENTS_LADDER=0x20000000;
constexpr int CONTENTS_CURRENT_0=0,CONTENTS_CURRENT_90=0,CONTENTS_CURRENT_180=0,
    CONTENTS_CURRENT_270=0, CONTENTS_CURRENT_UP=0,CONTENTS_CURRENT_DOWN=0;
constexpr int STUCK=0, PLAYER_JUMP=0, COLLISION_GROUP_PLAYER_MOVEMENT=0, MOVECOLLIDE_DEFAULT=0,
    FVPHYSICS_PLAYER_HELD=0, SPEED_CROPPED_DUCK=1, INVALID_ENTITY_HANDLE=-1;
struct Var { float n=0; float GetFloat()const{return n;} bool GetBool()const{return n!=0;} };
inline Var sv_accelerate,sv_airaccelerate,sv_friction{4},sv_maxvelocity,sv_stopspeed,
    sv_maxspeed{320},sv_bounce,sv_optimizedmovement{1},sv_noclipspeed{5},sv_noclipaccelerate{5},
    sv_ladder_angle{-0.707f},sv_ladder_dampen{0.2f},sv_rollangle,sv_rollspeed;
struct Globals{ float frametime=0,curtime=0; int maxClients=32; };
inline Globals globals, *gpGlobals=&globals;
template<class T> using CHandle=T*;
using EntityHandle_t=int;
struct IPhysicsObject{int GetGameFlags()const{return 0;}};
struct CBaseEntity{
    Vector GetAbsVelocity() const{return {};}
    IPhysicsObject* VPhysicsGetObject(){return nullptr;}
};
inline CBaseEntity world;
struct trace_t{
    Vector endpos;
    struct {Vector normal;} plane;
    float fraction=1;
    bool allsolid=false,startsolid=false;
    CBaseEntity* m_pEnt=nullptr;
    int contents=0;
    bool DidHitWorld()const{return m_pEnt==&world;}
};
struct surfacedata_t {
    struct {float jumpFactor=1,maxSpeedFactor=1;} game;
};
struct Player {
    struct {
        float m_flDucktime=0,m_flDuckJumpTime=0,m_flJumpTime=0,m_flStepSize=18,m_flFallVelocity=0;
        bool m_bDucked=false,m_bDucking=false,m_bAllowAutoMovement=true,m_bInDuckJump=false,m_bSlowMovement=false;
        Vector m_vecPunchAngle;
    } m_Local;
    struct {bool deadflag=false;} pl;
    surfacedata_t surface,*m_pSurfaceData=&surface;
    int flags=0, water=0, type=0, move=MOVETYPE_WALK;
    float grav=1,m_surfaceFriction=1,m_flWaterJumpTime=0,m_flSwimSoundTime=0;
    Vector base,eye{0,0,64},m_vecLadderNormal,m_vecWaterJumpVel;
    CBaseEntity* ground=nullptr;
    int GetMoveType()const{return move;}
    void SetMoveType(int t){move=t;}
    void SetMoveCollide(int){}
    int GetFlags()const{return flags;}
    void AddFlag(int f){flags|=f;}
    void RemoveFlag(int f){flags&=~f;}
    float GetGravity() const{return grav;}
    void SetGravity(float g){grav=g;}
    Vector GetBaseVelocity()const{return base;}
    void SetBaseVelocity(Vector b){base=b;}
    Vector GetViewOffset()const{return eye;}
    void SetViewOffset(Vector v){eye=v;}
    CBaseEntity* GetGroundEntity()const{return ground;}
    void SetGroundEntity(CBaseEntity* e){ground=e;}
    float GetStepSize()const{return 18;}
    int GetWaterLevel()const{return water;}
    void SetWaterLevel(int w){water=w;}
    int GetWaterType()const{return type;}
    void SetWaterType(int w){type=w;}
    bool IsObserver()const{return false;}
    void ResetLatched(){assert(false);}
    bool IsInAVehicle()const{return false;}
    void PlayStepSound(Vector,surfacedata_t*,float,bool){}
    void UpdateStepSound(surfacedata_t*,Vector,Vector){}
};
struct Move {
    Vector origin,m_vecVelocity,m_vecAngles,m_vecOldAngles,m_vecViewAngles,m_outWishVel,m_outJumpVel;
    float m_flMaxSpeed=0,m_flClientMaxSpeed=0,m_flForwardMove=0,m_flSideMove=0,m_flUpMove=0,m_outStepHeight=0;
    int m_nButtons=0,m_nOldButtons=0;
    bool m_bGameCodeMovedPlayer=false;
    const Vector& GetAbsOrigin()const{return origin;}
    void SetAbsOrigin(Vector p){origin=p;}
};
struct Helper{
    void PlayerSetAnimation(int){}
    void AddToTouched(trace_t&,Vector){}
    void ResetTouchList(){}
    bool IsFirstTimePredicted()const{return true;}
    int GetPointContents(Vector)const{return 0;}
};
inline Helper helper,*prediction=&helper,*enginetrace=&helper;
inline Helper* MoveHelper(){return &helper;}

struct CGameMovement{
    Player person;
    Move command;
    Player* player=&person;
    Move* mv=&command;
    int scenario=0,m_iSpeedCropped=0,m_nOldWaterLevel=0,m_nOnLadder=0;
    float m_flWaterEntryTime=0;
    Vector m_vecForward,m_vecRight,m_vecUp;
    bool jumped=false;
    #ifdef CARVE_MOM_BODY
    #include "virtual.inc"
    #else
    #include "declarations.inc"
    #endif
    void TryTouchGround(Vector,Vector,Vector,Vector,unsigned,int,trace_t&);
    void TracePlayerBBox(Vector a,Vector b,unsigned mask,int group,trace_t& tr){
        TryTouchGround(a,b,GetPlayerMins(),GetPlayerMaxs(),mask,group,tr);
    }
    int TestPlayerPosition(Vector a,int group,trace_t& tr){
        TracePlayerBBox(a,a,1,group,tr);
        return tr.startsolid?0:INVALID_ENTITY_HANDLE;
    }
    int GetPointContentsCached(Vector p,int){return scenario==6 && p.z<120?CONTENTS_WATER:0;}
    void CategorizeGroundSurface(trace_t&){player->m_surfaceFriction=1;}
    float GetCurrentGravity()const{return 800;}
    float GetAirSpeedCap()const{return 30;}
    float LadderDistance()const{return 2;}
    float ClimbSpeed()const{return 200;}
    unsigned LadderMask()const{return MASK_PLAYERSOLID;}
    bool GameHasLadders()const{return scenario==7;}
    bool OnLadder(const trace_t& t)const{return t.contents&CONTENTS_LADDER;}
    unsigned PlayerSolidMask()const{return MASK_PLAYERSOLID;}
    void OnJump(float){jumped=true;}
    void PlayerRoughLandingEffects(float){}
    bool CheckInterval(int)const{return false;}
    bool CheckStuck()const{return false;}
    void CheckFalling(){}
    void PlaySwimSound(){}
    bool IsDead()const{return false;}
    float ComputeConstraintSpeedFactor()const{return 1;}
    void DecayPunchAngle(){}
    float CalcRoll(Vector,Vector,float,float)const{return 0;}
    void ResetDuckLatched(){}
    bool CanUnDuckJump(trace_t&){return false;}
    void StartUnDuckJump(){assert(false);}
    void FinishUnDuckJump(trace_t&){assert(false);}
    void FullObserverMove(){assert(false);}
    void FullTossMove(){assert(false);}
};
