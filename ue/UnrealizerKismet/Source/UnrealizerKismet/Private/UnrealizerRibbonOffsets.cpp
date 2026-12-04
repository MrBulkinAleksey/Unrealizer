#include "UnrealizerRibbonOffsets.h"

#include "ParticleEmitterInstances.h"
#include "ParticleHelper.h"
#include "Particles/ParticleLODLevel.h"
#include "Particles/ParticleModuleRequired.h"
#include "Particles/TypeData/ParticleModuleTypeDataRibbon.h"

UUnrealizerRibbonOffsets::UUnrealizerRibbonOffsets()
{
	bUpdateModule = true;
}

void UUnrealizerRibbonOffsets::Update(const FUpdateContext& Context)
{
	FParticleEmitterInstance& Emitter = Context.Owner;
	if (Offsets.IsEmpty() || Emitter.TypeDataOffset <= 0)
	{
		return;
	}
	const UParticleLODLevel* LOD = Emitter.CurrentLODLevel;
	if (!LOD || !Cast<UParticleModuleTypeDataRibbon>(LOD->TypeDataModule)
		|| !LOD->RequiredModule || LOD->RequiredModule->bUseLocalSpace)
	{
		return;
	}

	// Ribbon assigns the strand index after the spawn modules and clears the
	// spawn flag when it updates bounds, after this update pass.
	for (int32 Index = 0; Index < Emitter.ActiveParticles; ++Index)
	{
		FBaseParticle* Particle = Emitter.GetParticle(Index);
		if ((Particle->Flags & STATE_Particle_JustSpawned) != 0)
		{
			const auto* Payload = reinterpret_cast<const FRibbonTypeDataPayload*>(
				reinterpret_cast<const uint8*>(Particle) + Emitter.TypeDataOffset);
			if (Payload->TrailIndex >= 0)
			{
				Particle->Location += Offsets[Payload->TrailIndex % Offsets.Num()];
			}
		}
	}
}
