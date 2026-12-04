#include "UnrealizerParticleImportTools.h"
#include "UnrealizerParticleColorParameter.h"

#include "Distributions/DistributionFloatConstantCurve.h"
#include "Distributions/DistributionFloatParticleParameter.h"
#include "Distributions/DistributionFloatUniform.h"
#include "Distributions/DistributionVectorConstantCurve.h"
#include "Distributions/DistributionVectorParticleParameter.h"
#include "Distributions/DistributionVectorUniform.h"
#include "Distributions/DistributionVectorUniformCurve.h"
#include "ParticleHelper.h"
#include "Engine/StaticMesh.h"
#include "Particles/Acceleration/ParticleModuleAcceleration.h"
#include "Particles/Attractor/ParticleModuleAttractorPoint.h"
#include "Particles/Beam/ParticleModuleBeamNoise.h"
#include "Particles/Beam/ParticleModuleBeamSource.h"
#include "Particles/Beam/ParticleModuleBeamTarget.h"
#include "Particles/Collision/ParticleModuleCollision.h"
#include "Particles/Color/ParticleModuleColor.h"
#include "Particles/Color/ParticleModuleColorOverLife.h"
#include "Particles/Color/ParticleModuleColorScaleOverLife.h"
#include "Particles/Lifetime/ParticleModuleLifetime.h"
#include "Particles/Location/ParticleModuleLocation.h"
#include "Particles/Location/ParticleModuleLocationWorldOffset.h"
#include "Particles/Location/ParticleModuleLocationPrimitiveCylinder.h"
#include "Particles/Location/ParticleModuleLocationPrimitiveSphere.h"
#include "Particles/Material/ParticleModuleMeshMaterial.h"
#include "Particles/Orientation/ParticleModuleOrientationAxisLock.h"
#include "Particles/ParticleLODLevel.h"
#include "Particles/ParticleModuleRequired.h"
#include "Particles/ParticleSpriteEmitter.h"
#include "Particles/ParticleSystem.h"
#include "Particles/ParticleSystemComponent.h"
#include "Particles/Rotation/ParticleModuleMeshRotation.h"
#include "Particles/Rotation/ParticleModuleRotation.h"
#include "Particles/RotationRate/ParticleModuleMeshRotationRate.h"
#include "Particles/RotationRate/ParticleModuleRotationRate.h"
#include "Particles/Size/ParticleModuleSize.h"
#include "Particles/Size/ParticleModuleSizeMultiplyLife.h"
#include "Particles/Size/ParticleModuleSizeScale.h"
#include "Particles/SubUV/ParticleModuleSubUV.h"
#include "Particles/Spawn/ParticleModuleSpawn.h"
#include "Particles/Spawn/ParticleModuleSpawnPerUnit.h"
#include "Particles/Trail/ParticleModuleTrailSource.h"
#include "Particles/TypeData/ParticleModuleTypeDataBeam2.h"
#include "Particles/TypeData/ParticleModuleTypeDataMesh.h"
#include "Particles/TypeData/ParticleModuleTypeDataRibbon.h"
#include "Particles/Velocity/ParticleModuleVelocity.h"
#include "StaticMeshCompiler.h"
#include "StaticMeshResources.h"

namespace
{
void SetRange(UObject* Outer, FRawDistributionFloat& Distribution, float Min, float Max)
{
	auto* Range = NewObject<UDistributionFloatUniform>(Outer);
	Range->Min = Min;
	Range->Max = Max;
	Distribution.Distribution = Range;
}

void SetRange(UObject* Outer, FRawDistributionVector& Distribution, const FBox& Bounds)
{
	auto* Range = NewObject<UDistributionVectorUniform>(Outer);
	Range->Min = Bounds.Min;
	Range->Max = Bounds.Max;
	Distribution.Distribution = Range;
}

template <typename DistributionType, typename RawType, typename SettingsType>
void SetParameter(UObject* Outer, RawType& Distribution, const SettingsType& Settings)
{
	if (Settings.Name.IsNone())
	{
		return;
	}
	auto* Parameter = NewObject<DistributionType>(Outer);
	Parameter->ParameterName = Settings.Name;
	Parameter->Constant = Settings.Constant;
	Parameter->MinInput = Settings.MinInput;
	Parameter->MaxInput = Settings.MaxInput;
	Parameter->MinOutput = Settings.MinOutput;
	Parameter->MaxOutput = Settings.MaxOutput;
	if constexpr (std::is_same_v<DistributionType, UDistributionFloatParticleParameter>)
	{
		Parameter->ParamMode = static_cast<DistributionParamMode>(Settings.Mode);
	}
	else
	{
		for (int32 Axis = 0; Axis < 3; ++Axis)
		{
			Parameter->ParamModes[Axis] = static_cast<DistributionParamMode>(Settings.Mode[Axis]);
		}
	}
	Distribution.Distribution = Parameter;
}

template <typename ModuleType>
ModuleType* EditImportedModule(UParticleSystem* System, UParticleLODLevel* LOD)
{
	for (TObjectPtr<UParticleModule>& Module : LOD->Modules)
	{
		if (ModuleType* Existing = Cast<ModuleType>(Module))
		{
			ModuleType* Copy = DuplicateObject(Existing, System);
			Copy->LODValidity = static_cast<uint8>(1u << LOD->Level);
			Module = Copy;
			return Copy;
		}
	}
	ModuleType* NewModule = NewObject<ModuleType>(System);
	NewModule->LODValidity = static_cast<uint8>(1u << LOD->Level);
	LOD->Modules.Add(NewModule);
	return NewModule;
}

EInterpCurveMode ParticleCurveMode(FName Mode)
{
	if (Mode == TEXT("constant"))
	{
		return CIM_Constant;
	}
	// Store the authored tangents without asking Cascade to recompute them.
	return Mode == TEXT("cubic") ? CIM_CurveBreak : CIM_Linear;
}

template <typename DistributionType, typename RawType, typename Convert>
void SetCurve(UObject* Outer, RawType& Distribution, const TArray<FUnrealizerImportedParticleCurveKey>& Keys, Convert ToValue)
{
	if (Keys.IsEmpty())
	{
		return;
	}
	auto* Curve = NewObject<DistributionType>(Outer);
	for (const FUnrealizerImportedParticleCurveKey& Key : Keys)
	{
		Curve->ConstantCurve.Points.Emplace(Key.Time, ToValue(Key.Value),
			ToValue(Key.ArriveTangent), ToValue(Key.LeaveTangent), ParticleCurveMode(Key.Mode));
	}
	Distribution.Distribution = Curve;
}

void SetBeamDistribution(UObject* Outer, FRawDistributionFloat& Distribution,
	const FUnrealizerImportedBeamDistribution& Value)
{
	if (Value.Range.Num() == 2)
	{
		const float A = Value.Range[0].X;
		const float B = Value.Range[1].X;
		SetRange(Outer, Distribution, FMath::Min(A, B), FMath::Max(A, B));
	}
	SetCurve<UDistributionFloatConstantCurve>(Outer, Distribution, Value.Curve,
		[](const FVector& Key) { return static_cast<float>(Key.X); });
}

void SetBeamDistribution(UObject* Outer, FRawDistributionVector& Distribution,
	const FUnrealizerImportedBeamDistribution& Value)
{
	if (!Value.UniformCurveSecond.IsEmpty() && Value.Curve.Num() == Value.UniformCurveSecond.Num())
	{
		auto* Curve = NewObject<UDistributionVectorUniformCurve>(Outer);
		Curve->bUseExtremes = Value.bUseExtremes;
		// Locks and mirroring are linear. Apply them to each key and tangent because
		// UE 5.9 applies LockedAxes[0] to both endpoints of a native uniform curve.
		const auto LockVector = [](FVector& Vector, int32 Lock)
		{
			switch (Lock)
			{
				case EDVLF_XY: Vector.Y = Vector.X; break;
				case EDVLF_XZ: Vector.Z = Vector.X; break;
				case EDVLF_YZ: Vector.Z = Vector.Y; break;
				case EDVLF_XYZ: Vector.Y = Vector.X; Vector.Z = Vector.X; break;
			}
		};
		const auto Pair = [&](FVector A, FVector B)
		{
			for (int32 Axis = 0; Axis < 3; ++Axis)
			{
				if (Value.MirrorFlags[Axis] == EDVMF_Same)
				{
					B[Axis] = A[Axis];
				}
				else if (Value.MirrorFlags[Axis] == EDVMF_Mirror)
				{
					B[Axis] = -A[Axis];
				}
			}
			LockVector(A, Value.LockedAxes.X);
			LockVector(B, Value.LockedAxes.Y);
			return FTwoVectors(A, B);
		};
		for (int32 Index = 0; Index < Value.Curve.Num(); ++Index)
		{
			const FUnrealizerImportedParticleCurveKey& A = Value.Curve[Index];
			const FUnrealizerImportedParticleCurveKey& B = Value.UniformCurveSecond[Index];
			Curve->ConstantCurve.Points.Emplace(A.Time, Pair(A.Value, B.Value),
				Pair(A.ArriveTangent, B.ArriveTangent), Pair(A.LeaveTangent, B.LeaveTangent),
				ParticleCurveMode(A.Mode));
		}
		Distribution.Distribution = Curve;
		return;
	}
	if (Value.Range.Num() == 2)
	{
		SetRange(Outer, Distribution, FBox(Value.Range[0].ComponentMin(Value.Range[1]),
			Value.Range[0].ComponentMax(Value.Range[1])));
	}
	SetCurve<UDistributionVectorConstantCurve>(Outer, Distribution, Value.Curve,
		[](const FVector& Key) { return Key; });
	if (!Value.ParameterName.IsNone())
	{
		auto* Parameter = NewObject<UDistributionVectorParticleParameter>(Outer);
		Parameter->ParameterName = Value.ParameterName;
		Parameter->Constant = Value.ParameterConstant;
		for (auto& Mode : Parameter->ParamModes)
		{
			Mode = DPM_Direct;
		}
		Distribution.Distribution = Parameter;
	}
}

void ApplyBeamType(UParticleSystem* System, UParticleEmitter* Emitter, const FUnrealizerImportedBeam& Beam)
{
	auto* TypeData = NewObject<UParticleModuleTypeDataBeam2>(System);
	TypeData->BeamMethod = static_cast<EBeam2Method>(Beam.Method);
	TypeData->TextureTile = Beam.TextureTile;
	TypeData->TextureTileDistance = Beam.TextureTileDistance;
	TypeData->Sheets = FMath::Max(Beam.Sheets, 1);
	TypeData->MaxBeamCount = FMath::Max(Beam.MaxBeamCount, 1);
	TypeData->Speed = Beam.Speed;
	TypeData->InterpolationPoints = FMath::Clamp(Beam.InterpolationPoints, 0,
		static_cast<int32>(FDynamicBeam2EmitterData::MaxInterpolationPoints));
	TypeData->bAlwaysOn = Beam.bAlwaysOn;
	TypeData->UpVectorStepSize = Beam.UpVectorStepSize;
	TypeData->TaperMethod = static_cast<EBeamTaperMethod>(Beam.TaperMethod);
	TypeData->RenderGeometry = Beam.bRenderGeometry;
	TypeData->RenderDirectLine = Beam.bRenderDirectLine;
	TypeData->RenderLines = Beam.bRenderLines;
	TypeData->RenderTessellation = Beam.bRenderTessellation;
	SetBeamDistribution(TypeData, TypeData->Distance, Beam.Distance);
	SetBeamDistribution(TypeData, TypeData->TaperFactor, Beam.TaperFactor);
	SetBeamDistribution(TypeData, TypeData->TaperScale, Beam.TaperScale);
	// Cascade uses LOD 0's type data and caches the per-LOD beam modules there.
	for (UParticleLODLevel* Level : Emitter->LODLevels)
	{
		Level->TypeDataModule = TypeData;
		TypeData->LODValidity |= static_cast<uint8>(1u << Level->Level);
	}
}

FName TrailParticleOffsetName(int32 EmitterIndex, int32 LODIndex)
{
	return FName(FString::Printf(TEXT("UE3RibbonSourceOffset_%d_%d"), EmitterIndex, LODIndex));
}

bool ApplyTrail(UParticleSystem* System, UParticleEmitter* Emitter, int32 EmitterIndex,
	const FUnrealizerImportedParticleTrail& Trail)
{
	if (Trail.SourceMethod == PET2SRCM_Particle)
	{
		int32 MatchingEmitters = 0;
		for (UParticleEmitter* Candidate : System->Emitters)
		{
			if (Candidate && Candidate->GetEmitterName() == Trail.SourceName)
			{
				if (Candidate == Emitter)
				{
					return false;
				}
				++MatchingEmitters;
			}
		}
		if (MatchingEmitters != 1)
		{
			return false;
		}
	}
	auto* TypeData = NewObject<UParticleModuleTypeDataRibbon>(System);
	TypeData->MaxTrailCount = Trail.MaxTrailCount;
	TypeData->MaxParticleInTrailCount = Trail.MaxParticles;
	TypeData->MaxTessellationBetweenParticles = Trail.TessellationFactor;
	TypeData->DistanceTessellationStepSize = Trail.TessellationStep;
	TypeData->TangentTessellationScalar = 0.0f;
	TypeData->bClipSourceSegement = Trail.bClipSourceSegment;
	TypeData->bRenderGeometry = Trail.bRenderGeometry;
	const bool bParticleSource = Trail.SourceMethod == PET2SRCM_Particle;
	const bool bUniformOffset = bParticleSource && !Trail.ParticleSourceOffset.IsZero();
	const bool bStrandOffsets = bParticleSource && Trail.ParticleTrailOffsetModule;
	// The default recalculation uses the unshifted current source. For a translated
	// ribbon, keep the tangents calculated from movement between source samples.
	TypeData->bEnablePreviousTangentRecalculation = !bUniformOffset && !bStrandOffsets;

	for (UParticleLODLevel* Level : Emitter->LODLevels)
	{
		Level->TypeDataModule = TypeData;
		const uint8 LODBit = static_cast<uint8>(1u << Level->Level);
		TypeData->LODValidity |= LODBit;
		if (Trail.SpawnSpacing > 0.0f)
		{
			auto* Spawn = EditImportedModule<UParticleModuleSpawnPerUnit>(System, Level);
			Spawn->UnitScalar = Trail.SpawnSpacing;
			Spawn->bProcessSpawnRate = false;
			SetRange(Spawn, Spawn->SpawnPerUnit, 1.0f, 1.0f);
		}
		if (Trail.SourceMethod >= 0 && Trail.SourceMethod < PET2SRCM_MAX && Trail.SourceStrength.Num() == 2)
		{
			auto* Source = EditImportedModule<UParticleModuleTrailSource>(System, Level);
			Source->SourceMethod = static_cast<ETrail2SourceMethod>(Trail.SourceMethod);
			Source->SourceName = Trail.SourceName;
			Source->SourceOffsetCount = Trail.SourceOffsets.Num();
			Source->SourceOffsetDefaults = Trail.SourceOffsets;
			Source->SelectionMethod = Trail.SourceSelection == EPSSM_Random ? EPSSM_Random : EPSSM_Sequential;
			SetRange(Source, Source->SourceStrength, Trail.SourceStrength[0], Trail.SourceStrength[1]);
		}
		if (bUniformOffset)
		{
			const FName OffsetName = TrailParticleOffsetName(EmitterIndex, Level->Level);
			auto* Offset = FindObjectFast<UParticleModuleLocationWorldOffset>(System, OffsetName);
			if (!Offset)
			{
				Offset = NewObject<UParticleModuleLocationWorldOffset>(System, OffsetName);
			}
			Offset->LODValidity = LODBit;
			SetRange(Offset, Offset->StartLocation, FBox(Trail.ParticleSourceOffset, Trail.ParticleSourceOffset));
			Level->Modules.AddUnique(Offset);
		}
		if (bStrandOffsets)
		{
			auto* Offset = DuplicateObject(Trail.ParticleTrailOffsetModule.Get(), System);
			Offset->LODValidity = LODBit;
			Level->Modules.RemoveAll([Offset](const UParticleModule* Module)
			{
				return Module && Module->GetClass() == Offset->GetClass();
			});
			Level->Modules.Add(Offset);
		}
	}
	return true;
}

void ApplyBeamModules(UParticleSystem* System, UParticleLODLevel* LOD, const FUnrealizerImportedParticleLOD& Settings)
{
	const FUnrealizerImportedBeamEndpoint& Source = Settings.BeamSource;
	if (Source.Method >= 0)
	{
		auto* Module = EditImportedModule<UParticleModuleBeamSource>(System, LOD);
		Module->bEnabled = true;
		Module->SourceMethod = static_cast<Beam2SourceTargetMethod>(Source.Method);
		Module->SourceTangentMethod = static_cast<Beam2SourceTargetTangentMethod>(Source.TangentMethod);
		Module->bSourceAbsolute = Source.bAbsolute;
		Module->bLockSource = Source.bLockPosition;
		Module->bLockSourceTangent = Source.bLockTangent;
		Module->bLockSourceStength = Source.bLockStrength;
		SetBeamDistribution(Module, Module->Source, Source.Position);
		SetBeamDistribution(Module, Module->SourceTangent, Source.Tangent);
		SetBeamDistribution(Module, Module->SourceStrength, Source.Strength);
	}
	const FUnrealizerImportedBeamEndpoint& Target = Settings.BeamTarget;
	if (Target.Method >= 0)
	{
		auto* Module = EditImportedModule<UParticleModuleBeamTarget>(System, LOD);
		Module->bEnabled = true;
		Module->TargetMethod = static_cast<Beam2SourceTargetMethod>(Target.Method);
		Module->TargetTangentMethod = static_cast<Beam2SourceTargetTangentMethod>(Target.TangentMethod);
		Module->bTargetAbsolute = Target.bAbsolute;
		Module->bLockTarget = Target.bLockPosition;
		Module->bLockTargetTangent = Target.bLockTangent;
		Module->bLockTargetStength = Target.bLockStrength;
		Module->LockRadius = Target.LockRadius;
		SetBeamDistribution(Module, Module->Target, Target.Position);
		SetBeamDistribution(Module, Module->TargetTangent, Target.Tangent);
		SetBeamDistribution(Module, Module->TargetStrength, Target.Strength);
	}
	const FUnrealizerImportedBeamNoise& Noise = Settings.BeamNoise;
	if (Noise.Frequency >= 0)
	{
		auto* Module = EditImportedModule<UParticleModuleBeamNoise>(System, LOD);
		Module->bEnabled = true;
		Module->bLowFreq_Enabled = Noise.bLowFreqEnabled;
		Module->Frequency = FMath::Min(Noise.Frequency, static_cast<int32>(FDynamicBeam2EmitterData::MaxNoiseFrequency));
		Module->Frequency_LowRange = FMath::Clamp(Noise.FrequencyLowRange, 0, Module->Frequency);
		Module->bNRScaleEmitterTime = Noise.bRangeScaleEmitterTime;
		Module->bSmooth = Noise.bSmooth;
		Module->NoiseLockRadius = Noise.LockRadius;
		Module->bNoiseLock = Noise.bLock;
		Module->bOscillate = Noise.bOscillate;
		Module->NoiseLockTime = Noise.LockTime;
		Module->NoiseTension = Noise.Tension;
		Module->bUseNoiseTangents = Noise.bUseNoiseTangents;
		Module->NoiseTessellation = FMath::Clamp(Noise.Tessellation, 1, UParticleModuleBeamNoise::MaxNoiseTessellation);
		Module->bTargetNoise = Noise.bTargetNoise;
		Module->FrequencyDistance = Noise.FrequencyDistance;
		Module->bApplyNoiseScale = Noise.bApplyScale;
		SetBeamDistribution(Module, Module->NoiseRange, Noise.Range);
		SetBeamDistribution(Module, Module->NoiseRangeScale, Noise.RangeScale);
		SetBeamDistribution(Module, Module->NoiseSpeed, Noise.Speed);
		SetBeamDistribution(Module, Module->NoiseTangentStrength, Noise.TangentStrength);
		SetBeamDistribution(Module, Module->NoiseScale, Noise.Scale);
	}
}

bool ApplyMeshSectionMaterials(UParticleSystem* System, UParticleLODLevel* LOD,
	const FUnrealizerImportedParticleLOD& Settings)
{
	auto* TypeData = Cast<UParticleModuleTypeDataMesh>(LOD->TypeDataModule);
	if (!TypeData)
	{
		return Settings.MeshSectionMaterials.IsEmpty();
	}
	if (!Settings.MeshSectionMaterials.IsEmpty())
	{
		UStaticMesh* Mesh = TypeData->Mesh;
		if (!Mesh || !LOD->RequiredModule->NamedMaterialOverrides.IsEmpty())
		{
			return false;
		}
		FStaticMeshCompilingManager::Get().FinishCompilation({Mesh});
		const FStaticMeshRenderData* RenderData = Mesh->GetRenderData();
		if (!RenderData || RenderData->LODResources.IsEmpty())
		{
			return false;
		}
		const auto& Sections = RenderData->LODResources[0].Sections;
		const auto& StaticMaterials = Mesh->GetStaticMaterials();
		if (Sections.Num() != Settings.MeshSectionMaterials.Num())
		{
			return false;
		}
		TArray<TObjectPtr<UMaterialInterface>> Materials;
		TSet<int32> SourceSections;
		for (const FStaticMeshSection& Section : Sections)
		{
			int32 Index = 0;
			if (Sections.Num() > 1)
			{
				if (!StaticMaterials.IsValidIndex(Section.MaterialIndex))
				{
					return false;
				}
				const FString Slot = StaticMaterials[Section.MaterialIndex].ImportedMaterialSlotName.ToString();
				const int32 Marker = Slot.Find(TEXT("_Section_"), ESearchCase::CaseSensitive, ESearchDir::FromEnd);
				if (!Slot.StartsWith(TEXT("UE3Particle_")) || Marker == INDEX_NONE ||
					!LexTryParseString(Index, *Slot.Mid(Marker + UE_ARRAY_COUNT(TEXT("_Section_")) - 1)))
				{
					return false;
				}
			}
			if (!Settings.MeshSectionMaterials.IsValidIndex(Index) || !Settings.MeshSectionMaterials[Index]
				|| SourceSections.Contains(Index))
			{
				return false;
			}
			SourceSections.Add(Index);
			Materials.Add(Settings.MeshSectionMaterials[Index]);
		}
		auto* Module = EditImportedModule<UParticleModuleMeshMaterial>(System, LOD);
		Module->bEnabled = true;
		Module->MeshMaterials = MoveTemp(Materials);
		TypeData->bOverrideMaterial = false;
	}
	if (Settings.MeshAlignment >= 0 && Settings.MeshAlignment < PSMA_MAX)
	{
		TypeData->MeshAlignment = static_cast<EMeshScreenAlignment>(Settings.MeshAlignment);
	}
	return true;
}

}

bool UUnrealizerParticleImportTools::ConfigureEmitter(UParticleSystem* System, UMaterialInterface* Material,
	UStaticMesh* Mesh, const FUnrealizerImportedParticleSettings& Settings, bool bAppend, int32 LODCount)
{
	if (!System || !Material || Settings.Rate < 0.0f || Settings.Lifetime.X < 0.0 || Settings.Lifetime.Y < 0.0)
	{
		return false;
	}

	auto* Emitter = NewObject<UParticleSpriteEmitter>(System, NAME_None, RF_Transactional);
	if (!Settings.EmitterName.IsNone())
	{
		Emitter->SetEmitterName(Settings.EmitterName);
	}
	if (Emitter->CreateLODLevel(0) == INDEX_NONE)
	{
		return false;
	}
	UParticleLODLevel* LOD = Emitter->GetLODLevel(0);
	if (!LOD || !LOD->SpawnModule || !LOD->RequiredModule)
	{
		return false;
	}

	LOD->RequiredModule->Material = Material;
	LOD->RequiredModule->ScreenAlignment = PSA_Rectangle;
	LOD->RequiredModule->bUseLocalSpace = Settings.bLocalSpace;
	SetRange(LOD->SpawnModule, LOD->SpawnModule->Rate, Settings.Rate, Settings.Rate);

	auto* Lifetime = NewObject<UParticleModuleLifetime>(System);
	SetRange(Lifetime, Lifetime->Lifetime, Settings.Lifetime.X, Settings.Lifetime.Y);
	auto* Size = NewObject<UParticleModuleSize>(System);
	SetRange(Size, Size->StartSize, Settings.Size);
	auto* Location = NewObject<UParticleModuleLocation>(System);
	SetRange(Location, Location->StartLocation, Settings.Location);
	auto* Velocity = NewObject<UParticleModuleVelocity>(System);
	SetRange(Velocity, Velocity->StartVelocity, Settings.Velocity);
	auto* Acceleration = NewObject<UParticleModuleAcceleration>(System);
	SetRange(Acceleration, Acceleration->Acceleration, Settings.Acceleration);
	LOD->Modules = { Lifetime, Size, Location, Velocity, Acceleration };

	if (Mesh)
	{
		auto* TypeData = NewObject<UParticleModuleTypeDataMesh>(System);
		TypeData->Mesh = Mesh;
		TypeData->bOverrideMaterial = true;
		LOD->TypeDataModule = TypeData;

		auto* Rotation = NewObject<UParticleModuleMeshRotationRate>(System);
		SetRange(Rotation, Rotation->StartRotationRate, FBox(FVector::ZeroVector, FVector::OneVector));
		LOD->Modules.Add(Rotation);
	}

	// Build each LOD from the basic emitter before applying per-LOD optional modules.
	Emitter->UpdateModuleLists();
	for (int32 Index = 1; Index < LODCount; ++Index)
	{
		if (Emitter->CreateLODLevel(Index) == INDEX_NONE)
		{
			return false;
		}
	}

	System->Modify();
	if (!bAppend)
	{
		System->Emitters.Reset();
	}
	System->Emitters.Add(Emitter);
	System->WarmupTime = Settings.Warmup;
	Emitter->UpdateModuleLists();
	System->BuildEmitters();
	System->PostEditChange();
	System->MarkPackageDirty();
	return true;
}

bool UUnrealizerParticleImportTools::ApplyImportedLOD(UParticleSystem* System, int32 EmitterIndex, int32 LODIndex,
	UMaterialInterface* Material, const FUnrealizerImportedParticleLOD& Settings)
{
	if (!System || !System->Emitters.IsValidIndex(EmitterIndex) || !System->Emitters[EmitterIndex])
	{
		return false;
	}
	UParticleEmitter* Emitter = System->Emitters[EmitterIndex];
	if (LODIndex < 0 || LODIndex >= 8)
	{
		return false;
	}
	UParticleLODLevel* LOD = Emitter->GetLODLevel(LODIndex);
	if (!LOD && LODIndex == Emitter->LODLevels.Num())
	{
		Emitter->CreateLODLevel(LODIndex);
		LOD = Emitter->GetLODLevel(LODIndex);
	}
	if (!LOD || !LOD->RequiredModule || !LOD->SpawnModule)
	{
		return false;
	}
	if (!ApplyMeshSectionMaterials(System, LOD, Settings))
	{
		return false;
	}
	if (LODIndex == 0 && Settings.Trail.bEnabled && !ApplyTrail(System, Emitter, EmitterIndex, Settings.Trail))
	{
		return false;
	}
	// Cascade can share modules across LODs. Give each imported LOD its authored values.
	auto DuplicateLODModule = [System, LODIndex](auto* Module)
	{
		auto* Copy = DuplicateObject(Module, System);
		Copy->LODValidity = static_cast<uint8>(1u << LODIndex);
		return Copy;
	};
	LOD->RequiredModule = DuplicateLODModule(LOD->RequiredModule.Get());
	LOD->SpawnModule = DuplicateLODModule(LOD->SpawnModule.Get());
	auto* Required = LOD->RequiredModule.Get();
	LOD->bEnabled = Settings.bEnabled;
	Required->bUseLocalSpace = Settings.bLocalSpace;
	Required->EmitterDuration = Settings.Duration;
	Required->bEmitterDurationUseRange = Settings.DurationLow >= 0.0f;
	Required->EmitterDurationLow = Required->bEmitterDurationUseRange ? Settings.DurationLow : Settings.Duration;
	Required->EmitterDelay = Settings.Delay;
	Required->EmitterLoops = Settings.Loops;
	Required->SubImages_Horizontal = FMath::Max(Settings.SubUV.X, 1);
	Required->SubImages_Vertical = FMath::Max(Settings.SubUV.Y, 1);
	Required->InterpolationMethod = static_cast<EParticleSubUVInterpMethod>(FMath::Clamp(Settings.SubUV.Z, 0, 4));
	Required->RandomImageTime = Settings.RandomImageTime;
	constexpr EParticleScreenAlignment Alignments[] = { PSA_Square, PSA_Rectangle, PSA_Velocity, PSA_TypeSpecific };
	if (Settings.ScreenAlignment >= 0 && Settings.ScreenAlignment < UE_ARRAY_COUNT(Alignments))
	{
		Required->ScreenAlignment = Alignments[Settings.ScreenAlignment];
	}
	if (Material)
	{
		Required->Material = Material;
	}
	if (LODIndex == 0 && Settings.Beam.Method >= 0)
	{
		ApplyBeamType(System, Emitter, Settings.Beam);
	}
	if (Cast<UParticleModuleTypeDataBeam2>(LOD->TypeDataModule))
	{
		ApplyBeamModules(System, LOD, Settings);
	}

	auto Scalar = [](auto* Module, FRawDistributionFloat& Distribution, const TArray<float>& Range)
	{
		if (Range.Num() == 2)
		{
			SetRange(Module, Distribution, FMath::Min(Range[0], Range[1]), FMath::Max(Range[0], Range[1]));
		}
	};
	auto Vector = [](auto* Module, FRawDistributionVector& Distribution, const TArray<FVector>& Range)
	{
		if (Range.Num() == 2)
		{
			SetRange(Module, Distribution, FBox(Range[0].ComponentMin(Range[1]), Range[0].ComponentMax(Range[1])));
		}
	};
	Scalar(LOD->SpawnModule.Get(), LOD->SpawnModule->Rate, Settings.SpawnRate);
	SetParameter<UDistributionFloatParticleParameter>(
		LOD->SpawnModule.Get(), LOD->SpawnModule->Rate, Settings.SpawnRateParameter);
	if (Settings.bHasBursts)
	{
		UParticleModuleSpawn* Spawn = LOD->SpawnModule;
		Spawn->ParticleBurstMethod = Settings.bInterpolatedBursts ? EPBM_Interpolated : EPBM_Instant;
		Spawn->BurstList.Reset(Settings.Bursts.Num());
		for (const FUnrealizerImportedParticleBurst& Entry : Settings.Bursts)
		{
			FParticleBurst& Burst = Spawn->BurstList.AddDefaulted_GetRef();
			Burst.Count = Entry.Count;
			Burst.CountLow = Entry.CountLow;
			Burst.Time = Entry.Time;
		}
	}


	bool bHasColor = false;
	const FName OffsetName = Settings.Trail.ParticleSourceOffset.IsZero()
		? NAME_None : TrailParticleOffsetName(EmitterIndex, LODIndex);
	for (TObjectPtr<UParticleModule>& Module : LOD->Modules)
	{
		if (!OffsetName.IsNone() && Module && Module->GetFName() == OffsetName)
		{
			continue;
		}
		if (auto* Lifetime = Cast<UParticleModuleLifetime>(Module); Lifetime && Settings.Lifetime.Num() == 2)
		{
			Lifetime = DuplicateLODModule(Lifetime);
			Scalar(Lifetime, Lifetime->Lifetime, Settings.Lifetime);
			Module = Lifetime;
		}
		else if (auto* Location = Cast<UParticleModuleLocation>(Module); Location && Settings.Location.Num() == 2)
		{
			Location = DuplicateLODModule(Location);
			Vector(Location, Location->StartLocation, Settings.Location);
			Module = Location;
		}
		else if (auto* Velocity = Cast<UParticleModuleVelocity>(Module); Velocity && Settings.Velocity.Num() == 2)
		{
			Velocity = DuplicateLODModule(Velocity);
			Vector(Velocity, Velocity->StartVelocity, Settings.Velocity);
			Module = Velocity;
		}
		else if (auto* Acceleration = Cast<UParticleModuleAcceleration>(Module); Acceleration && Settings.Acceleration.Num() == 2)
		{
			Acceleration = DuplicateLODModule(Acceleration);
			Vector(Acceleration, Acceleration->Acceleration, Settings.Acceleration);
			Module = Acceleration;
		}
		else if (auto* Size = Cast<UParticleModuleSize>(Module); Size && Settings.Size.Num() == 2)
		{
			Size = DuplicateLODModule(Size);
			Vector(Size, Size->StartSize, Settings.Size);
			Module = Size;
		}
		else if (auto* Color = Cast<UParticleModuleColor>(Module))
		{
			bHasColor = true;
			if (Settings.Color.Num() == 2 || Settings.Alpha.Num() == 2)
			{
				Color = DuplicateLODModule(Color);
				Vector(Color, Color->StartColor, Settings.Color);
				Scalar(Color, Color->StartAlpha, Settings.Alpha);
				Module = Color;
			}
		}
	}
	if (!bHasColor && (Settings.Color.Num() == 2 || Settings.Alpha.Num() == 2))
	{
		auto* Color = NewObject<UParticleModuleColor>(System);
		Color->LODValidity = static_cast<uint8>(1u << LODIndex);
		Vector(Color, Color->StartColor, Settings.Color);
		Scalar(Color, Color->StartAlpha, Settings.Alpha);
		LOD->Modules.Add(Color);
	}
	if (LOD->TypeDataModule && Cast<UParticleModuleTypeDataMesh>(LOD->TypeDataModule))
	{
		if (Settings.MeshRotation.Num() == 2)
		{
			auto* Rotation = EditImportedModule<UParticleModuleMeshRotation>(System, LOD);
			Vector(Rotation, Rotation->StartRotation, Settings.MeshRotation);
			Rotation->bInheritParent = Settings.bMeshRotationInheritsParent;
		}
		if (Settings.MeshRotationRate.Num() == 2)
		{
			auto* RotationRate = EditImportedModule<UParticleModuleMeshRotationRate>(System, LOD);
			Vector(RotationRate, RotationRate->StartRotationRate, Settings.MeshRotationRate);
		}
	}

	if (Settings.Rotation.Num() == 2)
	{
		auto* Rotation = EditImportedModule<UParticleModuleRotation>(System, LOD);
		Scalar(Rotation, Rotation->StartRotation, Settings.Rotation);
	}
	if (Settings.RotationRate.Num() == 2)
	{
		auto* RotationRate = EditImportedModule<UParticleModuleRotationRate>(System, LOD);
		Scalar(RotationRate, RotationRate->StartRotationRate, Settings.RotationRate);
	}

	auto ApplyAxes = [](auto* Module, const FIntVector& Positive, const FIntVector& Negative)
	{
		Module->Positive_X = Positive.X != 0;
		Module->Positive_Y = Positive.Y != 0;
		Module->Positive_Z = Positive.Z != 0;
		Module->Negative_X = Negative.X != 0;
		Module->Negative_Y = Negative.Y != 0;
		Module->Negative_Z = Negative.Z != 0;
	};
	auto ApplyVolume = [&](auto* Module, const FUnrealizerImportedParticleSphere& Volume)
	{
		Scalar(Module, Module->StartRadius, Volume.Radius);
		Vector(Module, Module->StartLocation, Volume.Center);
		ApplyAxes(Module, Volume.Positive, Volume.Negative);
		Module->SurfaceOnly = Volume.bSurfaceOnly;
		Module->Velocity = Volume.VelocityScale.Num() == 2;
		Scalar(Module, Module->VelocityScale, Volume.VelocityScale);
	};
	const FUnrealizerImportedParticleSphere& Sphere = Settings.Sphere;
	if (Sphere.Radius.Num() == 2 && Sphere.Center.Num() == 2)
	{
		ApplyVolume(EditImportedModule<UParticleModuleLocationPrimitiveSphere>(System, LOD), Sphere);
	}
	const FUnrealizerImportedParticleCylinder& Cylinder = Settings.Cylinder;
	if (Cylinder.Volume.Radius.Num() == 2 && Cylinder.Volume.Center.Num() == 2 && Cylinder.Height.Num() == 2)
	{
		auto* Location = EditImportedModule<UParticleModuleLocationPrimitiveCylinder>(System, LOD);
		ApplyVolume(Location, Cylinder.Volume);
		Scalar(Location, Location->StartHeight, Cylinder.Height);
		Location->HeightAxis = static_cast<CylinderHeightAxis>(FMath::Clamp(Cylinder.HeightAxis, 0, 2));
		Location->RadialVelocity = Cylinder.bRadialVelocity;
	}
	const FUnrealizerImportedParticlePointAttractor& Attractor = Settings.PointAttractor;
	if (Attractor.Position.Num() == 2 && Attractor.Range.Num() == 2 && Attractor.Strength.Num() == 2)
	{
		auto* Module = EditImportedModule<UParticleModuleAttractorPoint>(System, LOD);
		Vector(Module, Module->Position, Attractor.Position);
		Scalar(Module, Module->Range, Attractor.Range);
		Scalar(Module, Module->Strength, Attractor.Strength);
		ApplyAxes(Module, Attractor.Positive, Attractor.Negative);
		Module->StrengthByDistance = Attractor.bStrengthByDistance;
		Module->bAffectBaseVelocity = Attractor.bAffectBaseVelocity;
		Module->bOverrideVelocity = Attractor.bOverrideVelocity;
		Module->bUseWorldSpacePosition = Attractor.bWorldSpacePosition;
	}

	const FUnrealizerImportedParticleCollision& Collision = Settings.Collision;
	if (Collision.Completion >= EPCC_Kill && Collision.Completion <= EPCC_FreezeMovement &&
		Collision.Damping.Num() == 2 && Collision.RotationDamping.Num() == 2 &&
		Collision.MaxCollisions.Num() == 2 && Collision.ParticleMass.Num() == 2 && Collision.Delay.Num() == 2)
	{
		auto* Module = EditImportedModule<UParticleModuleCollision>(System, LOD);
		Vector(Module, Module->DampingFactor, Collision.Damping);
		Vector(Module, Module->DampingFactorRotation, Collision.RotationDamping);
		Scalar(Module, Module->MaxCollisions, Collision.MaxCollisions);
		Scalar(Module, Module->ParticleMass, Collision.ParticleMass);
		Scalar(Module, Module->DelayAmount, Collision.Delay);
		Module->CollisionCompletionOption = static_cast<EParticleCollisionComplete>(Collision.Completion);
		Module->DirScalar = Collision.DirectionScale;
		Module->VerticalFudgeFactor = Collision.VerticalFudge;
		Module->bApplyPhysics = Collision.bApplyPhysics;
		Module->bPawnsDoNotDecrementCount = Collision.bPawnsDoNotDecrement;
		Module->bOnlyVerticalNormalsDecrementCount = Collision.bOnlyVerticalNormalsDecrement;
	}

	if (Settings.AxisLock >= EPAL_NONE && Settings.AxisLock < EPAL_MAX)
	{
		auto* Lock = EditImportedModule<UParticleModuleOrientationAxisLock>(System, LOD);
		Lock->LockAxisFlags = static_cast<EParticleAxisLock>(Settings.AxisLock);
	}

	const auto AsFloat = [](const FVector& Value) { return static_cast<float>(Value.X); };
	const auto AsVector = [](const FVector& Value) { return Value; };
	if (!Settings.SubUVIndex.IsEmpty())
	{
		auto* SubUV = EditImportedModule<UParticleModuleSubUV>(System, LOD);
		SetCurve<UDistributionFloatConstantCurve>(SubUV, SubUV->SubImageIndex, Settings.SubUVIndex, AsFloat);
		SubUV->bUseRealTime = Settings.bSubUVRealTime;
	}
	if (Settings.bHasColorParameter)
	{
		auto* Color = EditImportedModule<UUnrealizerParticleColorParameter>(System, LOD);
		Color->ParameterName = Settings.ColorParameterName;
		Color->DefaultColor = Settings.ColorParameterDefault;
	}
	if (!Settings.ColorOverLife.IsEmpty() || !Settings.AlphaOverLife.IsEmpty())
	{
		auto* Color = EditImportedModule<UParticleModuleColorOverLife>(System, LOD);
		SetCurve<UDistributionVectorConstantCurve>(Color, Color->ColorOverLife, Settings.ColorOverLife, AsVector);
		SetCurve<UDistributionFloatConstantCurve>(Color, Color->AlphaOverLife, Settings.AlphaOverLife, AsFloat);
		if (Settings.ClampAlphaOverLife >= 0)
		{
			Color->bClampAlpha = Settings.ClampAlphaOverLife != 0;
		}
	}
	if (!Settings.ColorScaleOverLife.IsEmpty() || !Settings.AlphaScaleOverLife.IsEmpty()
		|| !Settings.AlphaScaleOverLifeParameter.Name.IsNone())
	{
		auto* Color = EditImportedModule<UParticleModuleColorScaleOverLife>(System, LOD);
		SetCurve<UDistributionVectorConstantCurve>(Color, Color->ColorScaleOverLife, Settings.ColorScaleOverLife, AsVector);
		SetCurve<UDistributionFloatConstantCurve>(Color, Color->AlphaScaleOverLife, Settings.AlphaScaleOverLife, AsFloat);
		SetParameter<UDistributionFloatParticleParameter>(
			Color, Color->AlphaScaleOverLife, Settings.AlphaScaleOverLifeParameter);
		Color->bEmitterTime = Settings.bColorScaleEmitterTime;
	}
	if (!Settings.SizeOverLife.IsEmpty())
	{
		auto* Size = EditImportedModule<UParticleModuleSizeMultiplyLife>(System, LOD);
		SetCurve<UDistributionVectorConstantCurve>(Size, Size->LifeMultiplier, Settings.SizeOverLife, AsVector);
		if (Settings.SizeOverLifeAxes.X >= 0)
		{
			Size->MultiplyX = Settings.SizeOverLifeAxes.X != 0;
		}
		if (Settings.SizeOverLifeAxes.Y >= 0)
		{
			Size->MultiplyY = Settings.SizeOverLifeAxes.Y != 0;
		}
		if (Settings.SizeOverLifeAxes.Z >= 0)
		{
			Size->MultiplyZ = Settings.SizeOverLifeAxes.Z != 0;
		}
	}

	if (!Settings.SizeScale.IsEmpty() || !Settings.SizeScaleParameter.Name.IsNone())
	{
		auto* Size = EditImportedModule<UParticleModuleSizeScale>(System, LOD);
		SetCurve<UDistributionVectorConstantCurve>(Size, Size->SizeScale, Settings.SizeScale, AsVector);
		SetParameter<UDistributionVectorParticleParameter>(Size, Size->SizeScale, Settings.SizeScaleParameter);
	}

	return true;
}

void UUnrealizerParticleImportTools::BindImportedActorParameter(
	UParticleSystemComponent* Component, FName Parameter, AActor* Actor)
{
	if (Component && Actor && !Parameter.IsNone())
	{
		Component->SetActorParameter(Parameter, Actor);
	}
}

void UUnrealizerParticleImportTools::RebuildImportedSystem(UParticleSystem* System, float Warmup,
	const TArray<float>& LODDistances, float LODCheckTime, bool bDirectLOD)
{
	if (!System)
	{
		return;
	}
	System->WarmupTime = Warmup;
	System->LODMethod = bDirectLOD ? PARTICLESYSTEMLODMETHOD_DirectSet : PARTICLESYSTEMLODMETHOD_Automatic;
	if (!LODDistances.IsEmpty())
	{
		System->LODDistances = LODDistances;
	}
	if (LODCheckTime >= 0.0f)
	{
		System->LODDistanceCheckTime = LODCheckTime;
	}
	for (UParticleEmitter* Emitter : System->Emitters)
	{
		if (Emitter)
		{
			Emitter->UpdateModuleLists();
		}
	}
	System->BuildEmitters();
	System->PostEditChange();
	System->MarkPackageDirty();
}
