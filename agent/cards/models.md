words: model, decor, tree, rock, house, car, ship, robot
# Ready models of `arcade`

Simple shapes for the decor. A game made of them alone looks like every other one: draw what the player looks at with `mesh`.

```ecs
use arcade;
grove : Spatial {
    for i in 0..5 { PineModel { position: {i * 1.6 - 3.2, 0, (i % 2) * 1.2} scale: 0.8 + i * 0.1 color: #3d5a80 } }
    RockModel { position: {1, 0, 2.5} color: #98a6b5 }
}
```

- They stand on y = 0, face +Z, are 1 m wide, and `color` tints them:
  `RobotModel KnightModel SlimeModel GhostModel SpikyModel DroneModel CarModel ShipModel TankModel CrystalModel CoinModel HeartModel StarModel KeyModel PotionModel BombModel ChestModel BulletModel RocketModel SpikesModel SawModel TurretModel TowerModel TreeModel PineModel BushModel RockModel CactusModel MushroomModel LollipopModel CrateModel BarrelModel LanternModel PillarModel HouseModel`.
