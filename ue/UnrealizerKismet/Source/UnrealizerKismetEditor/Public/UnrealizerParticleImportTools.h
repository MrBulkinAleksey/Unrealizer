#pragma once

#include "Kismet/BlueprintFunctionLibrary.h"
#include "UnrealizerParticleImportTools.generated.h"

class AActor;
class UMaterialInterface;
class UParticleModule;
class UParticleSystem;
class UParticleSystemComponent;
class UStaticMesh;

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticleSettings
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	FName EmitterName;

	UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Particle")
	float Rate = 1.0f;

	UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Particle")
	FVector2D Lifetime = FVector2D(1.0, 1.0);

	UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Particle")
	FBox Size = FBox(FVector(1.0), FVector(1.0));

	UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Particle")
	FBox Location = FBox(FVector::ZeroVector, FVector::ZeroVector);

	UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Particle")
	FBox Velocity = FBox(FVector::ZeroVector, FVector::ZeroVector);

	UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Particle")
	FBox Acceleration = FBox(FVector::ZeroVector, FVector::ZeroVector);

	UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Particle")
	float Warmup = 0.0f;

	UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Particle")
	bool bLocalSpace = false;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticleCurveKey
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	float Time = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FVector Value = FVector::ZeroVector;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FVector ArriveTangent = FVector::ZeroVector;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FVector LeaveTangent = FVector::ZeroVector;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FName Mode = TEXT("linear");
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedBeamDistribution
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> Range;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FUnrealizerImportedParticleCurveKey> Curve;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FUnrealizerImportedParticleCurveKey> UniformCurveSecond;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FIntPoint LockedAxes = FIntPoint::ZeroValue;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FIntVector MirrorFlags = FIntVector(1, 1, 1);

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bUseExtremes = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FName ParameterName;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FVector ParameterConstant = FVector::ZeroVector;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedBeam
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 Method = -1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 TextureTile = 1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float TextureTileDistance = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 Sheets = 1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 MaxBeamCount = 1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float Speed = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 InterpolationPoints = 0;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bAlwaysOn = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 UpVectorStepSize = 0;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution Distance;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 TaperMethod = 0;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution TaperFactor;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution TaperScale;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bRenderGeometry = true;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bRenderDirectLine = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bRenderLines = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bRenderTessellation = false;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticleTrail
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bEnabled = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 MaxTrailCount = 1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 MaxParticles = 0;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 TessellationFactor = 1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float TessellationStep = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bClipSourceSegment = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bRenderGeometry = true;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float SpawnSpacing = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 SourceMethod = -1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FName SourceName;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 SourceSelection = 1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> SourceStrength;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> SourceOffsets;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FVector ParticleSourceOffset = FVector::ZeroVector;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TObjectPtr<UParticleModule> ParticleTrailOffsetModule = nullptr;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedBeamEndpoint
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 Method = -1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 TangentMethod = 0;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bAbsolute = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bLockPosition = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bLockTangent = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bLockStrength = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution Position;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution Tangent;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution Strength;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float LockRadius = 10.0f;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedBeamNoise
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bLowFreqEnabled = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 Frequency = -1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 FrequencyLowRange = 0;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution Range;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution RangeScale;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bRangeScaleEmitterTime = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution Speed;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bSmooth = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float LockRadius = 1.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bLock = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bOscillate = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float LockTime = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float Tension = 0.5f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bUseNoiseTangents = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution TangentStrength;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 Tessellation = 1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bTargetNoise = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float FrequencyDistance = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bApplyScale = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamDistribution Scale;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticleSphere
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> Radius;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> Center;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FIntVector Positive = FIntVector(1, 1, 1);

	UPROPERTY(EditAnywhere, Category = "Particle")
	FIntVector Negative = FIntVector(1, 1, 1);

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bSurfaceOnly = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> VelocityScale;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticleCylinder
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedParticleSphere Volume;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> Height;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 HeightAxis = 2;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bRadialVelocity = true;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticlePointAttractor
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> Position;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> Range;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> Strength;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bStrengthByDistance = true;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bAffectBaseVelocity = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bOverrideVelocity = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bWorldSpacePosition = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FIntVector Positive = FIntVector(1, 1, 1);

	UPROPERTY(EditAnywhere, Category = "Particle")
	FIntVector Negative = FIntVector(1, 1, 1);
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticleCollision
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> Damping;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> RotationDamping;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> MaxCollisions;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> ParticleMass;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> Delay;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 Completion = -1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float DirectionScale = 1.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float VerticalFudge = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bApplyPhysics = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bPawnsDoNotDecrement = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bOnlyVerticalNormalsDecrement = false;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticleBurst
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 Count = 0;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 CountLow = -1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float Time = 0.0f;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticleScalarParameter
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	FName Name;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float Constant = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float MinInput = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float MaxInput = 1.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float MinOutput = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float MaxOutput = 1.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 Mode = 0;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticleVectorParameter
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	FName Name;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FVector Constant = FVector::ZeroVector;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FVector MinInput = FVector::ZeroVector;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FVector MaxInput = FVector::OneVector;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FVector MinOutput = FVector::ZeroVector;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FVector MaxOutput = FVector::OneVector;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FIntVector Mode = FIntVector::ZeroValue;
};

USTRUCT(BlueprintType)
struct FUnrealizerImportedParticleLOD
{
	GENERATED_BODY()

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bEnabled = true;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bLocalSpace = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float Duration = 1.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float DurationLow = -1.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	float Delay = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 Loops = 0;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FIntVector SubUV = FIntVector(1, 1, 0);

	UPROPERTY(EditAnywhere, Category = "Particle")
	float RandomImageTime = 0.0f;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 ScreenAlignment = -1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 AxisLock = -1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> MeshRotation;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> MeshRotationRate;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bMeshRotationInheritsParent = false;


	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> SpawnRate;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedParticleScalarParameter SpawnRateParameter;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bHasBursts = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bInterpolatedBursts = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FUnrealizerImportedParticleBurst> Bursts;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> Lifetime;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> Alpha;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> Rotation;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<float> RotationRate;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FUnrealizerImportedParticleCurveKey> ColorScaleOverLife;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FUnrealizerImportedParticleCurveKey> AlphaScaleOverLife;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedParticleScalarParameter AlphaScaleOverLifeParameter;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bColorScaleEmitterTime = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> Size;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> Location;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedParticleSphere Sphere;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedParticleCylinder Cylinder;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedParticlePointAttractor PointAttractor;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedParticleCollision Collision;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeam Beam;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamEndpoint BeamSource;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamEndpoint BeamTarget;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedBeamNoise BeamNoise;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedParticleTrail Trail;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<TObjectPtr<UMaterialInterface>> MeshSectionMaterials;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 MeshAlignment = -1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> Velocity;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> Acceleration;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FVector> Color;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bHasColorParameter = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FName ColorParameterName;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FColor ColorParameterDefault = FColor::White;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FUnrealizerImportedParticleCurveKey> SubUVIndex;

	UPROPERTY(EditAnywhere, Category = "Particle")
	bool bSubUVRealTime = false;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FUnrealizerImportedParticleCurveKey> ColorOverLife;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FUnrealizerImportedParticleCurveKey> AlphaOverLife;

	UPROPERTY(EditAnywhere, Category = "Particle")
	int32 ClampAlphaOverLife = -1;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FUnrealizerImportedParticleCurveKey> SizeOverLife;

	UPROPERTY(EditAnywhere, Category = "Particle")
	TArray<FUnrealizerImportedParticleCurveKey> SizeScale;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FUnrealizerImportedParticleVectorParameter SizeScaleParameter;

	UPROPERTY(EditAnywhere, Category = "Particle")
	FIntVector SizeOverLifeAxes = FIntVector(-1, -1, -1);

};

UCLASS()
class UNREALIZERKISMETEDITOR_API UUnrealizerParticleImportTools : public UBlueprintFunctionLibrary
{
	GENERATED_BODY()

public:
	/** Replace the emitter in an imported effect with a CPU Cascade emitter. */
	UFUNCTION(BlueprintCallable, Category = "Unreal Tournament|Editor")
	static bool ConfigureEmitter(UParticleSystem* System, UMaterialInterface* Material, UStaticMesh* Mesh,
		const FUnrealizerImportedParticleSettings& Settings, bool bAppend = false, int32 LODCount = 1);

	UFUNCTION(BlueprintCallable, Category = "Unreal Tournament|Editor")
	static bool ApplyImportedLOD(UParticleSystem* System, int32 EmitterIndex, int32 LODIndex,
		UMaterialInterface* Material, const FUnrealizerImportedParticleLOD& Settings);

	UFUNCTION(BlueprintCallable, Category = "Unreal Tournament|Editor")
	static void BindImportedActorParameter(UParticleSystemComponent* Component, FName Parameter, AActor* Actor);

	UFUNCTION(BlueprintCallable, Category = "Unreal Tournament|Editor")
	static void RebuildImportedSystem(UParticleSystem* System, float Warmup, const TArray<float>& LODDistances,
		float LODCheckTime, bool bDirectLOD);
};
